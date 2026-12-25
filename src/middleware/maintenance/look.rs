//! The tenant's own name, logo and colour on the maintenance page. All of it is optional: whatever
//! cannot be read is left out, and the page still says what it has to.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::optional::optional;
use crate::request_path::central_name;
use crate::scope::TenantScope;
use crate::site::{CentralSiteSource, Colour, SiteProfile, SiteSource, serve_asset};
use crate::storage::StorageSettings;
use crate::tenant::TenantId;

/// The longest the page waits for the tenant's row.
const LIMIT: Duration = Duration::from_secs(3);
/// The largest logo written into the page, in bytes.
const MAX_LOGO: usize = 256 * 1024;

/// What the page takes from the tenant's homepage.
#[derive(Debug, Default)]
pub(super) struct Look {
    pub(super) name: Option<String>,
    pub(super) colour: Option<Colour>,
    /// The logo as a `data:` address, and the colour it was chosen for.
    pub(super) logo: Option<(String, Colour)>,
}

/// The look of an active tenant. A homepage that is off gives nothing but the tenant's name: what
/// was drafted there is not public.
pub(super) async fn look(tenant: &TenantId, storage: Option<&StorageSettings>) -> Look {
    let scope = TenantScope::of_active(tenant.clone());
    match laravel::task::timeout(LIMIT, read(&scope)).await {
        Ok(Ok((Some(profile), _))) => Look {
            name: Some(profile.title().to_owned()),
            colour: Some(profile.primary.clone()),
            logo: storage.and_then(|storage| logo(&scope, &profile, storage)),
        },
        Ok(Ok((None, name))) => Look {
            name,
            ..Look::default()
        },
        // The error's text may hold connection details.
        Ok(Err(_)) | Err(_) => Look::default(),
    }
}

/// The published homepage, or else the tenant's name.
async fn read(scope: &TenantScope) -> laravel::Result<(Option<SiteProfile>, Option<String>)> {
    if let Some(own) = optional::<dyn SiteSource + Send + Sync>().await? {
        return Ok((own.profile(scope), None));
    }
    let central = CentralSiteSource::new(central_name().await?);
    let Some(record) = central.read(scope.tenant_id().as_str()).await? else {
        return Ok((None, None));
    };
    let published = record.on && record.revision > 0;
    let profile = published.then(|| record.draft.check().ok()).flatten();
    Ok((profile, record.name))
}

fn logo(
    scope: &TenantScope,
    profile: &SiteProfile,
    storage: &StorageSettings,
) -> Option<(String, Colour)> {
    let file = serve_asset(scope, storage, profile.logo()?);
    let image = file.status == 200 && file.content_type.starts_with("image/");
    if !image || file.body.len() > MAX_LOGO {
        return None;
    }
    let data = STANDARD.encode(&file.body);
    let address = format!("data:{};base64,{data}", file.content_type);
    Some((address, profile.background.clone()))
}

/// `colour`, moved towards `ink` until it stands out from `ground` (3 to 1, for a shape).
pub(super) fn visible(colour: &Colour, ground: [u8; 3], ink: [u8; 3]) -> String {
    let start = channels(colour.as_str());
    let mut shown = start;
    for step in 0..=10_u16 {
        shown = std::array::from_fn(|i| {
            let mixed = u16::from(start[i]) * (10 - step) + u16::from(ink[i]) * step;
            u8::try_from(mixed / 10).unwrap_or(u8::MAX)
        });
        if contrast(shown, ground) >= 3.0 {
            break;
        }
    }
    format!("#{:02x}{:02x}{:02x}", shown[0], shown[1], shown[2])
}

/// The channels of a checked `#rgb` or `#rrggbb`.
fn channels(hex: &str) -> [u8; 3] {
    let digits: Vec<u8> = hex
        .chars()
        .filter_map(|c| c.to_digit(16))
        .filter_map(|d| u8::try_from(d).ok())
        .collect();
    let at = |i: usize| digits.get(i).copied().unwrap_or_default();
    std::array::from_fn(|i| {
        if digits.len() == 3 {
            at(i) * 17
        } else {
            at(2 * i) * 16 + at(2 * i + 1)
        }
    })
}

/// The contrast ratio of WCAG 2.
fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let light = |c: [u8; 3]| {
        let [r, g, b] = c.map(|value| {
            let value = f64::from(value) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    if a > b { a / b } else { b / a }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 3] = [255, 255, 255];
    const BLACK: [u8; 3] = [0, 0, 0];

    #[test]
    fn the_contrast_is_the_one_of_wcag() {
        assert!((contrast(WHITE, BLACK) - 21.0).abs() < 0.01);
        assert!((contrast(channels("#777777"), WHITE) - 4.48).abs() < 0.01);
        assert_eq!(channels("#0af"), channels("#00aaff"));
    }

    #[test]
    fn a_colour_that_cannot_be_seen_is_moved_until_it_can() {
        let kept = Colour::new("#c2410c").expect("a colour");
        assert_eq!(visible(&kept, WHITE, BLACK), "#c2410c");
        for (faint, ground, ink) in [("#fff", WHITE, BLACK), ("#000", BLACK, WHITE)] {
            let faint = Colour::new(faint).expect("a colour");
            let shown = Colour::new(&visible(&faint, ground, ink)).expect("a colour");
            assert!(contrast(channels(shown.as_str()), ground) >= 3.0);
        }
    }
}
