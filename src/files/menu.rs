use std::path::PathBuf;

use ely_gpui_component::{
    i18n::text,
    menus::{Menu, MenuItem},
    primitives::IconName,
};
use gpui::{App, ClipboardItem, Entity};

use super::{Files, Here};

/// A right press's menu: local open/session, copy, download, upload, trash, and permanent destroy.
pub fn row(
    files: &Entity<Files>,
    path: PathBuf,
    here: PathBuf,
    folder: bool,
    local: bool,
    is_root: bool,
    cx: &App,
) -> Menu {
    let mut menu = Menu::new();
    if local {
        let open = path.clone();
        let host = files.clone();
        let session_here = here.clone();
        menu = menu
            .item(
                MenuItem::new(text(cx, "et.files.open", &[]))
                    .icon(IconName::ExternalLink)
                    .on_click(move |_, cx| {
                        log::info!("files: opening {}", open.display());
                        cx.open_with_system(&open);
                    }),
            )
            .item(
                MenuItem::new(text(cx, "et.files.new_session", &[]))
                    .icon(IconName::Terminal)
                    .on_click(move |_, cx| {
                        host.update(cx, |_, cx| cx.emit(Here(session_here.clone())))
                    }),
            )
            .separator();
    }
    let copy = path.clone();
    let dl_files = files.clone();
    let dl_path = path.clone();
    let ul_files = files.clone();
    let ul_dir = here;
    menu = menu
        .item(
            MenuItem::new(text(cx, "et.files.copy_path", &[]))
                .icon(IconName::Copy)
                .on_click(move |_, cx| match copy.to_str() {
                    Some(text) => {
                        log::info!("files: copied {text}");
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                    }
                    None => log::error!("files: {} is no UTF-8 to copy", copy.display()),
                }),
        )
        .separator()
        .item(
            MenuItem::new(text(cx, "et.files.download", &[]))
                .icon(IconName::Download)
                .on_click(move |window, cx| {
                    dl_files.update(cx, |files, cx| {
                        files.download_item(dl_path.clone(), folder, window, cx)
                    });
                }),
        )
        .item(
            MenuItem::new(text(cx, "et.files.upload", &[]))
                .icon(IconName::Upload)
                .on_click(move |window, cx| {
                    ul_files.update(cx, |files, cx| {
                        files.upload_here(ul_dir.clone(), window, cx)
                    });
                }),
        );
    if !is_root {
        let trash_files = files.clone();
        let trash_path = path.clone();
        let destroy_files = files.clone();
        let destroy_path = path;
        menu = menu
            .separator()
            .item(
                MenuItem::new(text(cx, "et.files.trash", &[]))
                    .icon(IconName::Trash2)
                    .on_click(move |_, cx| {
                        trash_files.update(cx, |files, cx| {
                            files.trash_item(trash_path.clone(), cx);
                        });
                    }),
            )
            .item(
                MenuItem::new(text(cx, "et.files.destroy", &[]))
                    .icon(IconName::TriangleAlert)
                    .on_click(move |_, cx| {
                        destroy_files.update(cx, |files, cx| {
                            files.ask_destroy(destroy_path.clone(), cx);
                        });
                    }),
            );
    }
    menu
}
