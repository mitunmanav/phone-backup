//! What is on the phone's screen, from `uiautomator dump`: each view's name, id and place in
//! pixels. The arranging uses it to find where the home screen's cells and dock places are, and
//! to see that the home screen is what is showing.

/// One view on the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Its id, such as com.android.launcher3:id/workspace; empty when it has none.
    pub id: String,
    pub class: String,
    pub package: String,
    /// What a screen reader says for it: an icon's name, a page's "Page 1 of 3".
    pub desc: String,
    pub text: String,
    /// Left, top, right, bottom, in pixels.
    pub bounds: (i32, i32, i32, i32),
}

impl Node {
    pub fn centre(&self) -> (i32, i32) {
        (
            (self.bounds.0 + self.bounds.2) / 2,
            (self.bounds.1 + self.bounds.3) / 2,
        )
    }

    pub fn width(&self) -> i32 {
        self.bounds.2 - self.bounds.0
    }

    pub fn height(&self) -> i32 {
        self.bounds.3 - self.bounds.1
    }

    /// The part of its id after `:id/`.
    pub fn short_id(&self) -> &str {
        self.id.rsplit(":id/").next().unwrap_or("")
    }
}

/// Every view in a `uiautomator dump`, in the order it lists them.
pub fn parse_view(xml: &str) -> Vec<Node> {
    let mut nodes = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<node ") {
        rest = &rest[start + 6..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        rest = &rest[end..];
        let Some(bounds) = attr(tag, "bounds").and_then(|b| parse_bounds(&b)) else {
            continue;
        };
        nodes.push(Node {
            id: attr(tag, "resource-id").unwrap_or_default(),
            class: attr(tag, "class").unwrap_or_default(),
            package: attr(tag, "package").unwrap_or_default(),
            desc: attr(tag, "content-desc").unwrap_or_default(),
            text: attr(tag, "text").unwrap_or_default(),
            bounds,
        });
    }
    nodes
}

/// The value of `name="…"` in a tag, with XML's escapes undone.
fn attr(tag: &str, name: &str) -> Option<String> {
    let key = format!(" {name}=\"");
    let start = format!(" {tag}").find(&key)? + key.len() - 1;
    let value = &tag[start..];
    let end = value.find('"')?;
    Some(unescape(&value[..end]))
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#10;", " ")
        .replace("&amp;", "&")
}

/// `[x1,y1][x2,y2]`.
fn parse_bounds(b: &str) -> Option<(i32, i32, i32, i32)> {
    let nums: Vec<i32> = b
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums[..] {
        [a, b, c, d] if c > a && d > b => Some((a, b, c, d)),
        _ => None,
    }
}

/// The page the home screen says is showing, counted from 0, from its "Page 2 of 3" (any
/// language's digits in that order), when it says one.
pub fn shown_page(nodes: &[Node], home_app: &str) -> Option<(u32, u32)> {
    nodes
        .iter()
        .filter(|n| n.package == home_app)
        .find_map(|n| {
            let lower = n.desc.to_lowercase();
            if !lower.contains("page") {
                return None;
            }
            let nums: Vec<u32> = n
                .desc
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|s| s.parse().ok())
                .collect();
            match nums[..] {
                [at, of] if at >= 1 && at <= of => Some((at - 1, of)),
                _ => None,
            }
        })
}

/// True when the home screen app is what the screen shows: its own views fill it, and no other
/// app's window, such as a dialog, sits on top.
pub fn home_is_showing(nodes: &[Node], home_app: &str) -> bool {
    let own = nodes.iter().filter(|n| n.package == home_app).count();
    let other = nodes
        .iter()
        .filter(|n| {
            !n.package.is_empty() && n.package != home_app && n.package != "com.android.systemui"
        })
        .count();
    own > 0 && other == 0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const HOME: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.android.launcher3" content-desc="" bounds="[0,0][1080,2400]"><node index="0" text="" resource-id="com.android.launcher3:id/workspace" class="android.widget.ScrollView" package="com.android.launcher3" content-desc="Page 1 of 2" bounds="[0,136][1080,2025]"><node index="0" text="Maps" resource-id="" class="android.widget.TextView" package="com.android.launcher3" content-desc="Maps" bounds="[270,1393][540,1708]" /><node index="1" text="" resource-id="" class="android.widget.FrameLayout" package="com.android.launcher3" content-desc="Folder: Google, 2 items" bounds="[540,1393][810,1708]" /></node><node index="1" text="" resource-id="com.android.launcher3:id/hotseat" class="android.view.ViewGroup" package="com.android.launcher3" content-desc="" bounds="[0,2025][1080,2268]"><node text="Phone" resource-id="" class="android.widget.TextView" package="com.android.launcher3" content-desc="Phone" bounds="[64,2054][254,2244]" /><node text="Tom &amp; Jerry &quot;HD&quot;" class="android.widget.TextView" package="com.android.launcher3" content-desc="Tom &amp; Jerry &quot;HD&quot;" bounds="[254,2054][444,2244]" /></node></node></hierarchy>"#;

    #[test]
    fn a_dump_gives_each_view_its_id_name_and_place() {
        let nodes = parse_view(HOME);

        let maps = nodes.iter().find(|n| n.desc == "Maps").unwrap();
        assert_eq!(maps.bounds, (270, 1393, 540, 1708));
        assert_eq!(maps.centre(), (405, 1550));
        let workspace = nodes.iter().find(|n| n.short_id() == "workspace").unwrap();
        assert_eq!(workspace.class, "android.widget.ScrollView");
    }

    #[test]
    fn escaped_names_read_as_written() {
        let nodes = parse_view(HOME);

        assert!(nodes.iter().any(|n| n.desc == "Tom & Jerry \"HD\""));
    }

    #[test]
    fn the_page_showing_is_read_from_its_description() {
        assert_eq!(
            shown_page(&parse_view(HOME), "com.android.launcher3"),
            Some((0, 2))
        );
        assert_eq!(shown_page(&parse_view(HOME), "com.other"), None);
    }

    #[test]
    fn the_home_screen_shows_unless_another_app_is_on_top() {
        let nodes = parse_view(HOME);
        assert!(home_is_showing(&nodes, "com.android.launcher3"));

        let dialog = HOME.replace(
            "</hierarchy>",
            r#"<node text="Uninstall" class="android.widget.Button" package="com.google.android.packageinstaller" content-desc="" bounds="[100,900][980,1100]" /></hierarchy>"#,
        );
        assert!(!home_is_showing(
            &parse_view(&dialog),
            "com.android.launcher3"
        ));
    }

    #[test]
    fn a_view_with_no_size_is_skipped() {
        let nodes = parse_view(
            r#"<node text="" class="x" package="p" content-desc="" bounds="[5,5][5,9]" />"#,
        );

        assert!(nodes.is_empty());
    }
}
