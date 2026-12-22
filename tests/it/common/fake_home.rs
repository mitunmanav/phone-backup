//! A home screen app on the fake phone. One built on Launcher3 prints its items as Launcher3
//! does when `dumpsys` asks; one that does not share prints only its provider's name.

use phone_backup::home_screen::{Kind, Layout, Place};

/// The fake phone's home screen app and what it holds.
#[derive(Clone)]
pub struct FakeHome {
    /// Its package name, such as com.google.android.apps.nexuslauncher.
    pub package: String,
    pub layout: Layout,
    /// False for a home screen app that keeps its layout to itself, as One UI Home does.
    pub shares: bool,
}

impl FakeHome {
    /// A Launcher3 home screen holding `layout`.
    pub fn launcher3(layout: Layout) -> FakeHome {
        FakeHome {
            package: layout.home_app.clone(),
            layout,
            shares: true,
        }
    }

    /// What the backup's read of the home screen prints.
    pub fn read_answer(&self) -> String {
        let mut out = format!("__pb_home {}\n", self.package);
        out += &format!(
            "ACTIVITY MANAGER ACTIVITIES (dumpsys activity {})\n",
            self.package
        );
        if !self.shares {
            return out + "__pb_end\n";
        }
        out += &self.dump();
        if let Some(grid) = self.layout.grid {
            out += &format!(
                "\tinv.numRows: {}\n\tinv.numColumns: {}\n",
                grid.rows, grid.columns
            );
        }
        if let Some(dock) = self.layout.dock {
            out += &format!("\tnumShownHotseatIcons: {dock}\n");
        }
        out + "__pb_end\n"
    }

    /// The items as Launcher3 on Android 13 prints them, with its numbers for containers.
    fn dump(&self) -> String {
        let mut out = String::from("Data Model:\n ---- items id map \n");
        for item in &self.layout.items {
            let (container, screen, x, y, rank) = match item.place {
                Place::Page { page, x, y } => (-100, i64::from(page), x, y, 0),
                Place::Dock { slot } => (-101, i64::from(slot), slot, 0, 0),
                Place::Folder { folder, rank } => (i64::from(folder), 0, rank % 4, rank / 4, rank),
                Place::SomeFolder { rank } => (0, 0, 0, 0, rank),
            };
            let kind = match item.kind {
                Kind::App => 0,
                Kind::Shortcut => 6,
                Kind::Folder => 2,
                Kind::Widget => 4,
                Kind::AppPair => 10,
            };
            let component = |p: &Option<String>| match (p, &item.activity) {
                (Some(p), Some(a)) => format!("ComponentInfo{{{p}/{a}}}"),
                (Some(p), None) => format!("ComponentInfo{{{p}/{p}.Main}}"),
                _ => "null".into(),
            };
            let (target, provider) = match item.kind {
                Kind::Widget => (
                    "null".to_string(),
                    format!(" providerName={}", component(&item.package)),
                ),
                _ => (component(&item.package), String::new()),
            };
            let user = if item.work { 10 } else { 0 };
            let title = if item.title.is_empty() {
                "null"
            } else {
                &item.title
            };
            out += &format!(
                "\tItemInfo(id={} type={kind} container={container} targetComponent={target} screen={screen} cell({x},{y}) span({},{}) minSpan(1,1) rank={rank} user=UserHandle{{{user}}} title={title}{provider})\n",
                item.id, item.width, item.height
            );
        }
        out
    }
}
