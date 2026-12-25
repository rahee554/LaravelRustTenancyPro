//! The POSTs of the Homepage tab: the one-click switch, and the form's buttons.

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::homepage::{BY_APPLICATION, central, managed_by_application};
use crate::admin_console::html::Html;
use crate::admin_console::pages::homepage as page;
use crate::admin_console::pages::homepage_form::{self, Shown};
use crate::admin_console::pages::parts;
use crate::admin_console::respond;
use crate::site::{Draft, MAX_SECTIONS, Saved, SectionText, preview_document};

const INCOMPLETE: &str = "The form was not complete.";
const CHANGED: &str = "Someone else saved this homepage first.";
const NOT_WRITTEN: &str = "The central database could not be written.";

#[laravel::input]
struct SwitchForm {
    state: Option<String>,
}

#[laravel::input]
struct HomepageForm {
    action: Option<String>,
    revision: Option<String>,
    title: Option<String>,
    primary: Option<String>,
    background: Option<String>,
    logo: Option<String>,
    heading: Option<Vec<Option<String>>>,
    body: Option<Vec<Option<String>>>,
}

impl HomepageForm {
    /// What was typed, sections in the order sent. No more than one past the limit is kept.
    fn draft(&self) -> Draft {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        let headings = self.heading.clone().unwrap_or_default();
        let bodies = self.body.clone().unwrap_or_default();
        let count = headings.len().max(bodies.len()).min(MAX_SECTIONS + 1);
        let at = |list: &[Option<String>], n: usize| list.get(n).cloned().flatten();
        Draft {
            title: text(&self.title),
            primary: text(&self.primary),
            background: text(&self.background),
            logo: text(&self.logo),
            sections: (0..count)
                .map(|n| SectionText {
                    heading: at(&headings, n).unwrap_or_default(),
                    body: at(&bodies, n).unwrap_or_default(),
                })
                .collect(),
        }
    }
}

/// `None` when the tenant does not exist or the application manages its homepage.
async fn refused(post: &Post<'_>) -> laravel::Result<Option<Response>> {
    if managed_by_application().await? {
        let why = BY_APPLICATION.replace('`', "");
        return Ok(Some(post.refuse(StatusCode::UNPROCESSABLE_ENTITY, &why)));
    }
    Ok(None)
}

fn tab(post: &Post<'_>, after: &str) -> Response {
    post.go(&format!("/tenants/{}/homepage{after}", post.id()))
}

pub(super) async fn switch(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let state = csrf::form::<SwitchForm>(request)
        .await
        .and_then(|form| form.state);
    let on = match state.as_deref() {
        Some("on") => true,
        Some("off") => false,
        _ => return Ok(post.refuse(unprocessable, INCOMPLETE)),
    };
    if let Some(answer) = refused(post).await? {
        return Ok(answer);
    }
    let source = central();
    if source.read(post.id()).await?.is_none() {
        return Ok(page::missing(&post.frame()));
    }
    let act = Act {
        actor: &post.session.operator,
        action: if on {
            "tenant.homepage_on"
        } else {
            "tenant.homepage_off"
        },
        target: post.id(),
        detail: "",
    };
    let work = async {
        source.switch(post.id(), on).await.map_err(|error| {
            audit_log::log_failure("homepage", &error);
            NOT_WRITTEN.to_owned()
        })
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => tab(post, ""),
            Err(why) => post.refuse(unprocessable, &why),
        },
    )
}

/// Save, add a section, remove one, or preview.
pub(super) async fn save(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(form) = csrf::form_within::<HomepageForm>(request, csrf::LARGE_FORM_LIMIT).await
    else {
        return Ok(post.refuse(unprocessable, INCOMPLETE));
    };
    let revision = form.revision.as_deref().and_then(|r| r.parse::<u64>().ok());
    let Some(revision) = revision else {
        return Ok(post.refuse(unprocessable, INCOMPLETE));
    };
    if let Some(answer) = refused(post).await? {
        return Ok(answer);
    }
    let source = central();
    let Some(record) = source.read(post.id()).await? else {
        return Ok(page::missing(&post.frame()));
    };
    let mut shown = Shown {
        draft: form.draft(),
        revision,
        problems: Vec::new(),
    };
    let action = form.action.as_deref().unwrap_or("save");
    let removed = action
        .strip_prefix("remove-")
        .and_then(|n| n.parse::<usize>().ok());
    if action == "add" || removed.is_some() {
        match removed {
            Some(n) if n < shown.draft.sections.len() => {
                shown.draft.sections.remove(n);
            }
            None if shown.draft.sections.len() < MAX_SECTIONS => {
                shown.draft.sections.push(SectionText::default());
            }
            _ => {}
        }
        let said = parts::paragraph("Nothing is saved yet.");
        return show(post, &record, &shown, StatusCode::OK, said).await;
    }
    shown.draft = shown.draft.tidied();
    if let Err(problems) = shown.draft.check() {
        shown.problems = problems;
        let said = parts::paragraph("Nothing was saved. Correct what is marked below.");
        return show(post, &record, &shown, unprocessable, said).await;
    }
    if action == "preview" {
        let mut draft = shown.draft.clone();
        draft.logo.clear();
        let Ok(profile) = draft.check() else {
            return Ok(post.refuse(unprocessable, INCOMPLETE));
        };
        let body = preview_document(&profile);
        return Ok(respond::sandboxed(body, post.arrival.https));
    }
    let detail = format!("from revision {revision}");
    let act = Act {
        actor: &post.session.operator,
        action: "tenant.homepage_save",
        target: post.id(),
        detail: &detail,
    };
    let work = async {
        match source.save(post.id(), revision, &shown.draft).await {
            Ok(Saved::Yes) => Ok(()),
            Ok(Saved::Changed) => Err(CHANGED.to_owned()),
            Ok(Saved::NoTenant) => Err("There is no tenant with this id.".to_owned()),
            Err(error) => {
                audit_log::log_failure("homepage", &error);
                Err(NOT_WRITTEN.to_owned())
            }
        }
    };
    match audited::run(post.conn, post.arrival, act, work).await? {
        Ok(()) => Ok(tab(post, "?saved=1")),
        Err(why) if why == CHANGED => conflict(post, shown).await,
        Err(why) => Ok(post.refuse(unprocessable, &why)),
    }
}

/// The second editor keeps their text, sees what the first saved, and may then save over it.
async fn conflict(post: &Post<'_>, mut shown: Shown) -> laravel::Result<Response> {
    let Some(record) = central().read(post.id()).await? else {
        return Ok(page::missing(&post.frame()));
    };
    shown.revision = record.revision;
    let said = parts::paragraph(
        "Someone else saved this homepage while you were editing, so nothing of yours was saved. \
         Your text is still in the form. This is what they saved; take over what you want to keep, \
         then press Save again to replace it.",
    )
    .part(homepage_form::summary(&record.draft));
    show(post, &record, &shown, StatusCode::CONFLICT, said).await
}

async fn show(
    post: &Post<'_>,
    record: &crate::site::Record,
    shown: &Shown,
    status: StatusCode,
    said: Html,
) -> laravel::Result<Response> {
    let frame = post.frame();
    page::view(
        &frame,
        post.conn,
        post.id(),
        record,
        shown,
        status,
        Some(said),
    )
    .await
}
