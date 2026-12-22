mod backup_tab;
mod bubbles;
mod cloud;
mod conversations;
mod courier;
mod device;
mod docs;
mod dropped;
mod home_tool;
mod keys;
mod people_tab;
mod phone_page;
mod photos_page;
mod picker;
mod progress;
mod read_page;
#[cfg(test)]
mod reader_tests;
mod recovery_key;
mod restore_preview;
mod restore_tab;
mod search_page;
mod sell_page;
mod settings;
mod shell;
mod space_tab;
mod texts_tab;
mod theme;
mod thumbs;
mod tools_page;
mod transfer_tab;
mod viewer;
mod widgets;
mod wifi;

pub(crate) use backup_tab::AppList;
pub(crate) use cloud::*;
pub(crate) use conversations::*;
pub(crate) use home_tool::HomeView;
pub(crate) use keys::{FIND_BOX, keys_list};
pub(crate) use phone_page::Manage;
#[cfg(any(debug_assertions, test))]
pub(crate) use phone_page::PhoneTab;
pub(crate) use photos_page::Photos;
pub(crate) use picker::*;
pub(crate) use progress::{Speed, problems};
pub(crate) use read_page::*;
pub(crate) use restore_preview::{lines_kept, narrows};
pub(crate) use search_page::{Search, version_words};
pub(crate) use sell_page::Sell;
pub(crate) use shell::{settings_page, side_page};
#[cfg(any(debug_assertions, test))]
pub(crate) use space_tab::List as SpaceList;
pub(crate) use texts_tab::{AGES, age_words};
pub(crate) use theme::*;
pub(crate) use thumbs::{forget_thumbs, thumbnail};
#[cfg(any(debug_assertions, test))]
pub(crate) use tools_page::TOOL_COUNT;
pub(crate) use widgets::*;
