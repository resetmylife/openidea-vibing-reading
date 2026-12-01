//! Reader 插件的宿主侧：持久化阅读进度、排版设置与老板键状态。
//!
//! 网页视图（opaque origin、无存储）通过 openidea.postMessage 与这里通信；
//! 这里用 host::storage 保存数据，并用 host::post_view_message 回复。
//! 协议为简单的 `|` 分隔字符串，避免额外的 JSON 依赖。

use openidea_plugin::host;
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, Plugin, register_plugin};

const VIEWS: [&str; 3] = ["reader", "ebook-txt", "ebook-epub"];
const K_BOSS: &str = "reader.boss.hidden";
const K_SETTINGS: &str = "reader.settings";
const K_TOGGLE: &str = "reader.open.visible";

/// 读取设置页里用户配置的老板键组合键；缺省回退到 Ctrl+3。
/// host::setting_string 返回的是去掉引号的 JSON 字符串。
fn configured_boss_key() -> String {
    host::setting_string("bossKey").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "Ctrl+3".into())
}

/// 读取用户配置的伪装文本；换行已在 JSON 中转义为 \n。
fn configured_boss_text() -> String {
    host::setting_string("bossText").unwrap_or_default()
}

/// 读取设置页配置的默认字号（像素），限制在 12–30，缺省 14。
fn configured_font_size() -> u32 {
    let raw = host::setting_string("fontSize").unwrap_or_default();
    raw.trim().parse::<u32>().unwrap_or(14).clamp(12, 30)
}

/// 用户在工具栏用 A-/A+ 手动调过的字号（存于 K_SETTINGS 第一段）。
/// 有则返回，否则用设置页默认值。手动调整优先于设置页默认。
fn effective_font_size() -> u32 {
    let manual = host::storage::get(K_SETTINGS)
        .ok()
        .flatten()
        .and_then(|v| v.split('|').next().map(str::to_string))
        .and_then(|s| s.parse::<u32>().ok())
        .map(|n| n.clamp(12, 30));
    manual.unwrap_or_else(configured_font_size)
}

fn progress_key(book: &str) -> String {
    format!("reader.progress.{book}")
}

fn enabled(v: bool) -> &'static str {
    if v { "1" } else { "0" }
}

/// 向所有阅读器视图广播消息；未打开的视图会返回错误，忽略即可。
fn broadcast(message: &str) {
    for view in VIEWS {
        let _ = host::post_view_message(view, message);
    }
}

#[derive(Default)]
struct ReaderPlugin;

impl Plugin for ReaderPlugin {
    fn run_command(
        &mut self,
        id: &str,
        _ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            // 从命令面板/快捷键打开独立阅读器工具窗口（无需先有文件）。
            "reader-open" => {
                host::storage::set(K_TOGGLE, "1")?;
                host::reveal_view("reader")?;
                broadcast("toggle-open");
                Ok(None)
            }
            // Alt+1 等快捷键：打开 / 收起阅读器。
            // 平台无 hide/close view API，因此"关闭"通过广播让页面回到欢迎页实现。
            "reader-toggle" => {
                let visible = host::storage::get(K_TOGGLE)?.as_deref() == Some("1");
                if visible {
                    host::storage::set(K_TOGGLE, "0")?;
                    broadcast("toggle-close");
                    Ok(Some("阅读器已收起，再按一次打开".into()))
                } else {
                    host::storage::set(K_TOGGLE, "1")?;
                    host::reveal_view("reader")?;
                    broadcast("toggle-open");
                    Ok(Some("阅读器已打开".into()))
                }
            }
            // 老板键：IDE 全局快捷键调用，即使阅读器没有焦点也能触发。
            "boss-toggle" => {
                let hidden = host::storage::get(K_BOSS)?.as_deref() == Some("1");
                let next = !hidden;
                host::storage::set(K_BOSS, enabled(next))?;
                broadcast(&format!("boss|{}", enabled(next)));
                Ok(Some(if next {
                    "阅读内容已隐藏，再按一次老板键恢复".into()
                } else {
                    "阅读内容已恢复".into()
                }))
            }
            // 设置页"测试老板键"按钮：立即切换一次遮蔽状态。
            "boss-test" => {
                let hidden = host::storage::get(K_BOSS)?.as_deref() == Some("1");
                let next = !hidden;
                host::storage::set(K_BOSS, enabled(next))?;
                broadcast(&format!("boss|{}", enabled(next)));
                Ok(Some(if next {
                    "老板键已触发：阅读内容已隐藏（再按一次恢复）".into()
                } else {
                    "老板键已触发：阅读内容已恢复".into()
                }))
            }
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }
}

impl Views for ReaderPlugin {
    // 网页视图自带页面，不会调用 render；这里提供空实现满足导出要求。
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        Ok(View::message("Reader"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        let ViewEvent::Message(message) = event else {
            return Ok(());
        };
        let parts: Vec<&str> = message.split('|').collect();
        match parts.as_slice() {
            // progress|<book>|<chapter>|<page>|<total>
            ["progress", book, chapter, page, _total] => {
                host::storage::set(
                    &progress_key(book),
                    &format!("{chapter}|{page}"),
                )?;
            }
            // restore|<book> → 回复 restore|<chapter>|<page>
            // 无存档时也回复 restore|0|0，让 WebView 结束"等待恢复"状态并开始保存进度。
            ["restore", book] => {
                let value = host::storage::get(&progress_key(book))?
                    .unwrap_or_else(|| "0|0".into());
                let _ = host::post_view_message(view, &format!("restore|{value}"));
            }
            // settings|<size>|<line-height index>|<font index>
            ["settings", size, line, font] => {
                host::storage::set(
                    K_SETTINGS,
                    &format!("{size}|{line}|{font}"),
                )?;
            }
            ["restore-settings"] => {
                if let Some(value) = host::storage::get(K_SETTINGS)? {
                    let _ = host::post_view_message(view, &format!("settings|{value}"));
                }
            }
            // 工具栏按钮：切换老板键状态并广播给所有视图
            ["boss-toggle"] => {
                let hidden = host::storage::get(K_BOSS)?.as_deref() == Some("1");
                let next = !hidden;
                host::storage::set(K_BOSS, enabled(next))?;
                broadcast(&format!("boss|{}", enabled(next)));
            }
            ["boss-state"] => {
                let hidden = host::storage::get(K_BOSS)?.as_deref() == Some("1");
                let _ = host::post_view_message(view, &format!("boss|{}", enabled(hidden)));
            }
            // 页面通知 wasm 记录阅读器可见状态，供 Alt+1 翻转判断
            ["toggle-on"] => { host::storage::set(K_TOGGLE, "1")?; }
            // 页面请求用户在设置页配置的字号、老板键组合键与伪装文本。
            // 用 | 分隔，字段内的 | 与换行分别转义为 %7C 与 %0A。
            ["settings-get"] => {
                let size = effective_font_size();
                let key = configured_boss_key().replace('|', "%7C").replace('\n', "%0A");
                let text = configured_boss_text().replace('|', "%7C").replace('\n', "%0A");
                let _ = host::post_view_message(view, &format!("settings-get|{size}|{key}|{text}"));
            }
            _ => {}
        }
        Ok(())
    }
}

register_plugin!(ReaderPlugin, views);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_keys_are_stable() {
        assert_eq!(progress_key("book.txt"), "reader.progress.book.txt");
    }

    #[test]
    fn boss_flag_encoding() {
        assert_eq!(enabled(true), "1");
        assert_eq!(enabled(false), "0");
    }

    /// 回归测试（PR #394 评审）：打开书时若先写 progress 再请求 restore，
    /// 初始页 0 会覆盖存档。修复后 WebView 先请求 restore，wasm 必须原样回传存档。
    #[test]
    fn restore_returns_saved_position_without_overwrite() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        let book = "book.txt";
        // 预设上次读到第 5 页（存档 "0|5"）
        host::storage::set(&progress_key(book), "0|5").unwrap();

        let mut p = ReaderPlugin;
        // 修复后 WebView 的第一条消息是 restore，而不是 progress|...|0
        p.handle("reader", ViewEvent::Message(format!("restore|{book}")), &host.invocation())
            .unwrap();

        // 回复必须是存档原值 0|5，且存档未被覆盖
        let replies = host.view_messages();
        assert_eq!(replies.last().map(|(_, m)| m.as_str()), Some("restore|0|5"));
        assert_eq!(
            host.storage().get(&progress_key(book)).map(String::as_str),
            Some("0|5")
        );
    }

    /// 新书没有存档时也要回复 restore|0|0，让 WebView 结束等待并开始保存进度。
    #[test]
    fn restore_without_saved_position_replies_zero() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        let book = "new-book.txt"; // 无存档

        let mut p = ReaderPlugin;
        p.handle("reader", ViewEvent::Message(format!("restore|{book}")), &host.invocation())
            .unwrap();

        let replies = host.view_messages();
        assert_eq!(replies.last().map(|(_, m)| m.as_str()), Some("restore|0|0"));
    }
}
