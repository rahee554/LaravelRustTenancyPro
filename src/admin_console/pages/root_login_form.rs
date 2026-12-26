//! The form of a database administrator's login.

use super::field::{self, Field};
use crate::admin_console::html::Html;
use crate::root_login::{Family, RootLogin, TLS_MODES};

/// The form's own fields. The password's is always empty.
pub(super) fn fields(family: Family, login: Option<&RootLogin>, server: Option<&str>) -> Html {
    let place = server.and_then(|server| crate::database::endpoint::split_endpoint(server).ok());
    let host = login.map(|login| login.host.as_str());
    let host = host.or(place.map(|(host, _)| host)).unwrap_or_default();
    let port = login
        .map(|login| login.port)
        .or(place.map(|(_, port)| port));
    let text = |name, label, hint, attributes, value: &str| {
        let field = Field {
            name,
            label,
            hint,
            attributes,
            value,
            error: None,
        };
        field.html()
    };
    const PLAIN: &str = " autocomplete=\"off\" autocapitalize=\"none\" spellcheck=\"false\"";
    text(
        "host",
        "Host",
        "A name or an address, without a port. Write it as in the application's configuration.",
        " maxlength=\"253\" autocomplete=\"off\" autocapitalize=\"none\" spellcheck=\"false\" \
         required",
        host,
    )
    .part(text(
        "port",
        "Port",
        "From 1 to 65535.",
        " inputmode=\"numeric\" pattern=\"[0-9]{1,5}\" maxlength=\"5\" autocomplete=\"off\" \
         required",
        &port.unwrap_or(family.port()).to_string(),
    ))
    .part(text(
        "username",
        "User",
        "Such as root or postgres.",
        " maxlength=\"128\" autocomplete=\"off\" autocapitalize=\"none\" spellcheck=\"false\" \
         required",
        login.map(|l| l.username.as_str()).unwrap_or_default(),
    ))
    .part(password())
    .part(tls(login))
    .part(text(
        "ca_file",
        "Certificate authority file",
        "Optional, only for the two choices that check the certificate: a PEM file on this server.",
        PLAIN,
        login.map(|l| l.ca_file.as_str()).unwrap_or_default(),
    ))
}

fn password() -> Html {
    Html::default()
        .raw("<div class=\"field\"><label for=\"password\">Password</label>")
        .raw("<input type=\"password\" id=\"password\" name=\"password\" maxlength=\"512\"")
        .raw(" autocomplete=\"new-password\" required")
        .part(field::described("password", None))
        .raw(">")
        .part(field::hint(
            "password",
            "Always typed again, also to change another field. It is never shown.",
        ))
        .raw("</div>")
}

const fn tls_words(name: &str) -> &'static str {
    match name.as_bytes() {
        b"verify-full" => "Encrypted, certificate and host name checked (best)",
        b"verify-ca" => "Encrypted, certificate checked",
        b"require" => "Encrypted, certificate not checked",
        b"prefer" => "Encrypted if the server can, else not",
        _ => "Not encrypted (only on this machine)",
    }
}

fn tls(login: Option<&RootLogin>) -> Html {
    let chosen = login.map_or("require", |login| login.tls.as_str());
    let mut html = Html::default()
        .raw("<div class=\"field\"><label for=\"tls\">Protection of the connection (TLS)</label>")
        .raw("<select id=\"tls\" name=\"tls\"")
        .part(field::described("tls", None))
        .raw(">");
    for mode in TLS_MODES {
        let name = mode.as_str();
        html = html.raw("<option value=\"").raw(name).raw("\"");
        if name == chosen {
            html = html.raw(" selected");
        }
        html = html.raw(">").raw(tls_words(name)).raw("</option>");
    }
    html.raw("</select>")
        .part(field::hint(
            "tls",
            "Across a network, choose one that checks the certificate.",
        ))
        .raw("</div>")
}
