//! Explains once what is recorded and how to prevent it.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;

use adw::prelude::*;
use copyferry_core::data_dir;

const TEXT: &str = "你复制的文字和图片会保存在这台电脑上，默认保留 7 天。只有你自己配对的另一台电脑也会收到，不会发送到别处。\
从状态栏图标可以查看和重新复制。

历史没有加密。密码管理器标记为敏感的内容不会记录，但其他地方复制的密码和验证码会。\
复制这类内容前，可以在图标的菜单里暂停记录。";

pub fn show_once(window: &gtk::Window) {
    // Without a place to remember it, this would come back every time.
    let Ok(marker) = data_dir().map(|dir| dir.join("welcomed")) else {
        return;
    };
    let mut new = OpenOptions::new();
    if new
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
        .is_err()
    {
        return;
    }
    let dialog = adw::AlertDialog::new(Some("copyferry 会记录剪贴板"), Some(TEXT));
    dialog.add_response("ok", "知道了");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.present(Some(window));
}
