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
/// 当前共享书籍的元信息：`<bookKey>|<safeName>|<numChunks>`，跨窗口共享。
const K_BOOK_META: &str = "reader.book.meta";

/// 一本书的某个数据块（base64 文本）的存储键。
fn book_chunk_key(book: &str, idx: &str) -> String {
    format!("reader.book.{book}.{idx}")
}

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
            // ── 当前书籍跨窗口共享 ──────────────────────────────────────────
            // 书内容按 base64 分块存进共享 storage（用户级目录，跨 IDE 进程可见）。
            // 每本书的内容以 book key 区分；写新书前先删除该书旧的分块，避免残留。

            // book-put-meta|<book>|<num-chunks>|<name>|<kind>
            // 标记开始写一本共享书：先清掉这本书的旧分块，再写元信息。
            // name 中的 | 由页面转义为 %7C，kind 为 txt / epub。
            ["book-put-meta", book, chunks, name, kind] => {
                for k in host::storage::keys(&format!("reader.book.{book}."))? {
                    let _ = host::storage::delete(&k);
                }
                host::storage::set(
                    &format!("reader.book.{book}.meta"),
                    &format!("{chunks}|{name}|{kind}"),
                )?;
            }
            // book-put-chunk|<book>|<idx>|<base64>
            ["book-put-chunk", book, idx, data] => {
                host::storage::set(&book_chunk_key(book, idx), data)?;
            }
            // book-put-done|<book>
            // 全部块写完后登记为"当前书"，供新窗口发现与加载。
            ["book-put-done", book] => {
                host::storage::set(K_BOOK_META, book)?;
            }
            // book-current → 回复 book-current|<book>，无共享书则回 book-current|
            ["book-current"] => {
                let book = host::storage::get(K_BOOK_META)?.unwrap_or_default();
                let _ = host::post_view_message(view, &format!("book-current|{book}"));
            }
            // book-get-meta|<book> → 回复 book-meta|<chunks>|<name>|<kind>
            ["book-get-meta", book] => {
                let meta = host::storage::get(&format!("reader.book.{book}.meta"))?
                    .unwrap_or_else(|| "0||txt".into());
                let _ = host::post_view_message(view, &format!("book-meta|{meta}"));
            }
            // book-get-chunk|<book>|<idx> → 回复 book-chunk|<idx>|<base64>
            ["book-get-chunk", book, idx] => {
                let data = host::storage::get(&book_chunk_key(book, idx))?.unwrap_or_default();
                let _ = host::post_view_message(view, &format!("book-chunk|{idx}|{data}"));
            }
            // restore|<book> → 回复 restore|<book>|<chapter>|<page>
            // 必须回传 book key：换书后仍在途的旧书回复否则会被当成新书的存档，
            // 导致页码在旧位置与新位置之间来回跳（WebView 侧按 key 丢弃不匹配的回复）。
            // 无存档时也回复 0|0，让 WebView 结束"等待恢复"状态并开始保存进度。
            ["restore", book] => {
                let value = host::storage::get(&progress_key(book))?
                    .unwrap_or_else(|| "0|0".into());
                let _ = host::post_view_message(view, &format!("restore|{book}|{value}"));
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

        // 回复必须是存档原值 0|5（并带上 book key），且存档未被覆盖
        let replies = host.view_messages();
        assert_eq!(
            replies.last().map(|(_, m)| m.as_str()),
            Some("restore|book.txt|0|5")
        );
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
        assert_eq!(
            replies.last().map(|(_, m)| m.as_str()),
            Some("restore|new-book.txt|0|0")
        );
    }

    /// 回归测试（换书页码来回跳）：restore 回复必须携带被查询的 book key。
    /// WebView 依赖它丢弃换书前在途的旧书回复，否则旧书进度会套到新书上。
    #[test]
    fn restore_reply_carries_the_requested_book_key() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        host::storage::set(&progress_key("old.txt"), "967|9058").unwrap();
        host::storage::set(&progress_key("new.txt"), "0|0").unwrap();

        let mut p = ReaderPlugin;
        // 新书查询只能拿到新书的 key 与存档，绝不能串成旧书的 967|9058
        p.handle("reader", ViewEvent::Message("restore|new.txt".into()), &host.invocation())
            .unwrap();
        assert_eq!(
            host.view_messages().last().map(|(_, m)| m.as_str()),
            Some("restore|new.txt|0|0")
        );

        p.handle("reader", ViewEvent::Message("restore|old.txt".into()), &host.invocation())
            .unwrap();
        assert_eq!(
            host.view_messages().last().map(|(_, m)| m.as_str()),
            Some("restore|old.txt|967|9058")
        );
    }

    /// 当前书写入后应可被其他窗口发现：book-current 回传 book key，
    /// book-get-meta / book-get-chunk 回传元信息与分块内容。
    #[test]
    fn current_book_is_discoverable_and_chunks_round_trip() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        let mut p = ReaderPlugin;

        // 模拟一个窗口写入共享书：元信息 + 两个分块 + 登记为当前书
        p.handle("reader", ViewEvent::Message("book-put-meta|novel.txt|2|novel.txt|txt".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-chunk|novel.txt|0|QUJD".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-chunk|novel.txt|1|REVG".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-done|novel.txt".into()), &host.invocation()).unwrap();

        // 另一个窗口发现当前书
        p.handle("reader", ViewEvent::Message("book-current".into()), &host.invocation()).unwrap();
        assert_eq!(host.view_messages().last().map(|(_, m)| m.as_str()), Some("book-current|novel.txt"));

        // 读取元信息与分块
        p.handle("reader", ViewEvent::Message("book-get-meta|novel.txt".into()), &host.invocation()).unwrap();
        assert_eq!(host.view_messages().last().map(|(_, m)| m.as_str()), Some("book-meta|2|novel.txt|txt"));
        p.handle("reader", ViewEvent::Message("book-get-chunk|novel.txt|1".into()), &host.invocation()).unwrap();
        assert_eq!(host.view_messages().last().map(|(_, m)| m.as_str()), Some("book-chunk|1|REVG"));
    }

    /// 重新写同一本书时应清掉旧分块，避免残留块累积占用 64MB 配额。
    #[test]
    fn rewriting_book_clears_stale_chunks() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        let mut p = ReaderPlugin;

        // 第一版有 3 个块
        p.handle("reader", ViewEvent::Message("book-put-meta|novel.txt|3|n|txt".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-chunk|novel.txt|0|A".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-chunk|novel.txt|1|B".into()), &host.invocation()).unwrap();
        p.handle("reader", ViewEvent::Message("book-put-chunk|novel.txt|2|C".into()), &host.invocation()).unwrap();
        assert!(host.storage().get("reader.book.novel.txt.2").is_some());

        // 第二版只有 1 个块：book-put-meta 应清掉旧的 0/1/2
        p.handle("reader", ViewEvent::Message("book-put-meta|novel.txt|1|n|txt".into()), &host.invocation()).unwrap();
        assert!(host.storage().get("reader.book.novel.txt.0").is_none());
        assert!(host.storage().get("reader.book.novel.txt.2").is_none());
    }

    /// 尚无共享书时 book-current 回空串，页面据此保留欢迎页。
    #[test]
    fn book_current_is_empty_without_shared_book() {
        use openidea_plugin::mock::MockHost;
        let host = MockHost::install().with_capabilities(&["storage"]);
        let mut p = ReaderPlugin;
        p.handle("reader", ViewEvent::Message("book-current".into()), &host.invocation()).unwrap();
        assert_eq!(host.view_messages().last().map(|(_, m)| m.as_str()), Some("book-current|"));
    }
}
