//! Take tracking pixels out of a message: invisible images that tell the sender
//! when, where and how often it was opened.
//!
//! Images are blanked rather than removed, so that nothing moves. This can't
//! catch everything: any picture can have an address made up for one recipient.

use std::collections::HashMap;

use markup5ever_rcdom::{Handle, NodeData};
use url::Url;

use crate::html::{attr, hidden, is_remote};

/// Who, the end of the host name without its digits (`cmail19.com` is
/// `cmail.com`), and a part of the rest of the address. Either may be empty.
///
/// Mostly from MailTrackerBlocker, Copyright (c) 2020 Aaron Lee, BSD 3-Clause:
/// <https://github.com/apparition47/MailTrackerBlocker>
const KNOWN: &[(&str, &str, &str)] = &[
    ("Mailchimp", "list-manage.com", "/track/open"),
    ("Mailchimp", "mailchimp.com", "/mctx/opens"),
    ("Mailchimp", "mandrillapp.com", "/track/open"),
    ("SendGrid", "", "/wf/open"),
    ("SendGrid", "sendgrid.net", "/trk"),
    ("SendGrid", "sendgrid.net", "/mpss/o"),
    ("SendGrid", "sendgrid.net", "/ss/o"),
    ("HubSpot", "", "/e2t/o/"),
    ("HubSpot", "", "/e2t/to/"),
    ("HubSpot", "", "/e3t/bto/"),
    ("HubSpot", "", "/e3t/cto/"),
    ("HubSpot", "", "/__ptq.gif"),
    ("HubSpot", "track.getsidekick.com", ""),
    ("HubSpot", "t.sidekickopen.com", ""),
    ("Klaviyo", "trk.klaviyomail.com", ""),
    ("Klaviyo", "klclick.com", "/o/"),
    ("Amazon", "awstrack.me", ""),
    ("Amazon", "", "/gp/r.html"),
    ("Amazon", "", "/gp/forum/email/tracking"),
    ("Salesforce", "", "/open.aspx?"),
    ("Salesforce", "exacttarget.com", "/pixel.gif"),
    ("Salesforce", "igodigital.com", ""),
    ("Salesforce", "krxd.net", ""),
    ("Pardot", "pardot.com", "/r/"),
    ("Marketo", "", "/trk?t=1&mid="),
    ("Iterable", "", "/s/eo/"),
    ("Customer.io", "customeriomail.com", "/e/o"),
    ("Customer.io", "customer.io", "/e/o"),
    // The start of compressed data in Base64.
    ("Mailgun", "", "/o/eJ"),
    ("Mailtrack", "mailtrack.io", ""),
    ("Mailtrack", "mltrk.io", ""),
    ("Yesware", "yesware.com", ""),
    ("Litmus", "emltrk.com", ""),
    ("LinkedIn", "linkedin.com", "/emimp/"),
    ("Facebook", "facebook.com", "/tr?"),
    ("Facebook", "facebook.com", "/tr/"),
    ("Facebook", "facebook.com", "/email_open_log_pic.php"),
    ("Google", "doubleclick.net", ""),
    ("Google", "google-analytics.com", ""),
    ("Google", "notifications.googleapis.com", "/email/t"),
    ("Google", "youtube.com", "/gen_204"),
    ("Google", "youtube.com", "/attribution_link"),
    ("Microsoft", "bat.bing.com", ""),
    ("X", "t.co", "/i/adsct"),
    ("X", "analytics.twitter.com", ""),
    ("Adobe", "demdex.net", ""),
    ("Adobe", "omtrdc.net", ""),
    ("Comscore", "scorecardresearch.com", ""),
    ("Constant Contact", "rs.net", "/on.jsp"),
    ("Campaign Monitor", "cmail.com", "/t/"),
    ("Campaign Monitor", "createsend.com", "/t/"),
    ("ActiveCampaign", "", "/lt.php?"),
    ("ActiveCampaign", "", "/Prod/link-tracker?"),
    ("Postmark", "pstmrk.it", ""),
    ("SparkPost", "sparkpostmail.com", ""),
    ("Substack", "substack.com", "/o/"),
    ("Superhuman", "r.superhuman.com", ""),
    ("Streak", "mailfoogae.appspot.com", ""),
    ("Mixmax", "email.mixmax.com", ""),
    ("Mixmax", "track.mixmax.com", ""),
    ("Mixmax", "mixmax.com", "/api/track/"),
    ("Brevo", "sendibtd.com", ""),
    ("Brevo", "sendibw.com", "/track/"),
    ("Acoustic", "", "/open/log/"),
    ("Acoustic", "mkt.com", "/open"),
    ("Mailjet", "mjt.lu", "/oo/"),
    ("MailerLite", "", "/link/o/"),
    ("MailerLite", "clicks.mlsend.com", ""),
    ("Omnisend", "", "/transactional/track/"),
    ("Sailthru", "sailthru.com", "/trk"),
    ("Intercom", "via.intercom.io", "/o"),
    ("Intercom", "intercom-mail.com", "/o"),
    ("Outreach", "app.outreach.io", ""),
    ("Outreach", "", "/api/mailings/opened"),
    ("Keap", "infusionsoft.com", "/app/emailOpened"),
    ("Close", "", "/email_opened"),
    ("Validity", "returnpath.net", "/pixel.gif"),
    ("Segment", "api.segment.io", "/pixel/"),
    ("Boomerang", "mailstat.us", ""),
    ("GMass", "gmtrack.net", ""),
    ("Gmelius", "gml.email", ""),
    // Nobody in particular, but nothing else is called this.
    ("", "", "/track/open"),
    ("", "", "/pixel.gif"),
    ("", "", "/open.gif"),
];

/// A transparent pixel.
const BLANK: &str = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

/// Whose tracker `url` is, if it is a known one.
fn known(url: &str) -> Option<String> {
    let url = url.trim();
    let url = Url::parse(&if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() }).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let plain: String = host.chars().filter(|c| !c.is_ascii_digit()).collect();
    let rest = &url[url::Position::BeforePath..];
    let (name, ..) = KNOWN.iter().find(|(_, h, part)| {
        let here = h.is_empty() || plain.strip_suffix(h).is_some_and(|before| before.is_empty() || before.ends_with('.'));
        here && rest.contains(part)
    })?;
    Some(if name.is_empty() { host } else { (*name).to_owned() })
}

fn host(url: &str) -> String {
    let url = url.trim();
    let url = Url::parse(&if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() });
    url.ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

/// `1`, `1px` or `1.0px`, but not `1%`.
fn pixels(s: &str) -> Option<f32> {
    let s = s.trim().trim_end_matches("!important").trim();
    s.strip_suffix("px").unwrap_or(s).trim().parse().ok()
}

enum Sight {
    Visible,
    /// Takes up room, but there is nothing to see.
    Spacer,
    Invisible,
}

/// What an image looks like, going by its declared size.
fn sight(node: &Handle) -> Sight {
    let style = attr(node, "style").unwrap_or_default().to_ascii_lowercase();
    let style: HashMap<&str, &str> = style.split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim(), v.trim())).collect();
    if style.get("opacity").and_then(|v| pixels(v)) == Some(0.) {
        return Sight::Invisible;
    }
    let side = |name: &str| {
        let own = style.get(name).map(|v| pixels(v)).unwrap_or_else(|| pixels(&attr(node, name).unwrap_or_default()));
        let max = style.get(format!("max-{name}").as_str()).and_then(|v| pixels(v));
        match (own, max) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    };
    match (side("width"), side("height")) {
        (Some(w), Some(h)) if w <= 3. && h <= 3. => Sight::Invisible,
        (Some(a), _) | (_, Some(a)) if a <= 0. => Sight::Invisible,
        (Some(a), None) | (None, Some(a)) if a <= 1. => Sight::Invisible,
        (Some(w), Some(h)) if w.min(h) <= 1. => Sight::Spacer,
        _ => Sight::Visible,
    }
}

/// Replace trackers in `url(…)`, and note whose they were.
fn scrub_css(css: &str, found: &mut Vec<String>) -> Option<String> {
    let lower = css.to_ascii_lowercase();
    let (mut out, mut done, mut from) = (String::new(), 0, 0);
    while let Some(at) = lower[from..].find("url(") {
        let start = from + at + 4;
        let end = css[start..].find(')').map_or(css.len(), |n| start + n);
        from = end;
        let url = css[start..end].trim().trim_matches(['"', '\'']);
        if let Some(who) = is_remote(url).then(|| known(url)).flatten() {
            found.push(who);
            out.push_str(&css[done..start]);
            out.push_str("data:,");
            done = end;
        }
    }
    (done > 0).then(|| out + &css[done..])
}

/// Blank all trackers in `document`. Returns whose they were, one name for each.
pub(crate) fn strip(document: &Handle) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![(document.clone(), false)];
    while let Some((node, mut unseen)) = stack.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            // Something hidden that has a class may be there for small screens.
            unseen |= hidden(&node) && attr(&node, "class").is_none();
            let src = attr(&node, "src").filter(|s| is_remote(s));
            let mut blank = false;
            if &*name.local == "img"
                && let Some(src) = &src
            {
                let sight = if unseen { Sight::Invisible } else { sight(&node) };
                // Shared by all recipients, and only there for the layout.
                let filler = ["spacer", "transparent.", "blank.", "clear.gif"].iter().any(|w| src.to_ascii_lowercase().contains(w));
                let who = known(src).or_else(|| (matches!(sight, Sight::Invisible) && !filler).then(|| host(src)));
                blank = who.is_some() || !matches!(sight, Sight::Visible);
                found.extend(who);
            }
            let mut attrs = attrs.borrow_mut();
            attrs.retain_mut(|a| match &*a.name.local {
                "src" if blank => {
                    a.value = BLANK.into();
                    true
                }
                // Not worth telling its candidates apart.
                "srcset" => !blank && !a.value.split([' ', ',']).any(|u| is_remote(u) && known(u).is_some()),
                "src" | "background" | "poster" | "href" if &*name.local != "a" && &*name.local != "area" => {
                    let who = is_remote(&a.value).then(|| known(&a.value)).flatten();
                    let keep = who.is_none();
                    found.extend(who);
                    keep
                }
                "style" => {
                    if let Some(css) = scrub_css(&a.value, &mut found) {
                        a.value = css.into();
                    }
                    true
                }
                _ => true,
            });
            if &*name.local == "style" {
                for c in node.children.borrow().iter() {
                    if let NodeData::Text { contents } = &c.data {
                        let css = scrub_css(&contents.borrow(), &mut found);
                        if let Some(css) = css {
                            *contents.borrow_mut() = css.into();
                        }
                    }
                }
            }
        }
        // In the order of the document.
        stack.extend(node.children.borrow().iter().rev().map(|c| (c.clone(), unseen)));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::{WebTheme, safe_document, web_page};

    fn page(html: &str) -> crate::html::WebPage {
        web_page(html, true, &WebTheme { dark: false, page: "#fff".into(), text: "#000".into(), link: "red".into() })
    }

    #[test]
    fn invisible_images_go() {
        for img in [
            "<img src='https://a.example/x?id=1' width=1 height=1>",
            "<img src='https://a.example/x?id=1' width='1px'>",
            "<img src='//a.example/x?id=1' style='width:0;height:0'>",
            "<img src='https://a.example/x?id=1' style='WIDTH: 1px !important; HEIGHT: 1px'>",
            "<img src='https://a.example/x?id=1' width=600 height=300 style='max-height:0px'>",
            "<img src='https://a.example/x?id=1' style='display:none'>",
            "<img src='https://a.example/x?id=1' style='opacity:0'>",
            "<div style='display:none'><p><img src='https://a.example/x?id=1'></p></div>",
        ] {
            let p = page(&format!("<p>hi</p>{img}"));
            assert_eq!(p.trackers, ["a.example"], "{img}");
            assert!(!p.document.contains("a.example") && p.document.contains(BLANK), "{img}: {}", p.document);
            assert_eq!(p.remote_images, 0, "{img}");
        }
    }

    #[test]
    fn known_trackers_go_whatever_their_size() {
        for (src, who) in [
            ("https://shop.us4.list-manage.com/track/open.php?u=1&id=2", "Mailchimp"),
            ("https://u123.ct.sendgrid.net/wf/open?upn=abc", "SendGrid"),
            ("https://acme.cmail19.com/t/r-o-abc/o.gif", "Campaign Monitor"),
            ("http://r20.rs6.net/on.jsp?ca=1", "Constant Contact"),
            ("https://news.example.com/pixel.gif?u=1", "news.example.com"),
        ] {
            let p = page(&format!("<img src='{src}' width=300 height=200 srcset='{src} 2x'>"));
            assert_eq!(p.trackers, [who], "{src}");
            assert!(!p.document.contains("http:") && !p.document.contains("srcset"), "{}", p.document);
        }
        // Not by the name alone.
        assert!(page("<img src='https://notyesware.com/logo.png'>").trackers.is_empty());
    }

    #[test]
    fn pictures_stay() {
        let html = "<img src='https://a.example/logo.png' width=120 height=40><img src='https://a.example/b.png'>\
                    <img src='https://a.example/c.png' width='100%' height=1000><img src='cid:x' width=1 height=1>\
                    <img src='https://a.example/phone.png' class='mobile' style='display:none'>\
                    <a href='https://acme.cmail19.com/t/link'>go</a>";
        let p = page(html);
        assert!(p.trackers.is_empty(), "{:?}", p.trackers);
        assert_eq!(p.remote_images, 4);
        assert!(p.document.contains("cid:x") && p.document.contains("/t/link"));
    }

    #[test]
    fn spacers_are_blanked_but_not_counted() {
        for img in
            ["<img src='https://a.example/line.gif' width=600 height=1>", "<img src='https://a.example/spacer.gif' width=1 height=1>"]
        {
            let p = page(img);
            assert!(p.trackers.is_empty() && !p.document.contains("a.example"), "{img}");
        }
    }

    #[test]
    fn styles_are_searched_too() {
        let html = "<style>.a{background:URL( \"https://x.emltrk.com/v2/1\" )} .b{background:url(https://a.example/b.png)}</style>\
                    <td style='color:red;background-image:url(//t.yesware.com/t/1)' background='https://beacon.krxd.net/x'>é</td>";
        let p = page(&format!("<table><tr>{html}</table>"));
        let mut who = p.trackers.clone();
        who.sort();
        assert_eq!(who, ["Litmus", "Salesforce", "Yesware"]);
        for gone in ["emltrk", "yesware", "krxd"] {
            assert!(!p.document.contains(gone), "{gone}: {}", p.document);
        }
        assert!(p.document.contains("a.example/b.png") && p.document.contains("color:red") && p.document.contains('é'));
    }

    #[test]
    fn also_in_the_browser() {
        let d = safe_document("<img src='https://a.example/x' width=1 height=1>", true);
        assert!(!d.contains("a.example"), "{d}");
    }
}
