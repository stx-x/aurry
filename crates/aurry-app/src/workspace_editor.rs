//! 工作区 · 纯净 SQL 代码舱执行、就地格式化与注释快捷键

use aurry_proto::WorkbenchAction;
use gpui_kit::component::input::EditorState;
use gpui_kit::*;

use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 运行 SQL 代码舱（选中片段优先，否则运行全文）
    pub(crate) fn run_active_code_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_sql_editor_contents(window, cx);
    }

    /// 切换 SQL 行注释（`-- `）
    pub(crate) fn toggle_active_editor_comments(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sql_line_comments(window, cx);
    }

    /// 原地格式化 SQL 编辑器：
    /// - 若内容无变化直接保持原位；
    /// - 使用 `replace_all` 保留 `⌘Z` 撤销栈；
    /// - 智能锚定格式化前所在行与列位置并同步恢复视口滚动偏移，绝不跳回第一行！
    pub(crate) fn format_editor_in_place(
        &mut self,
        editor: &Entity<EditorState>,
        formatter: impl FnOnce(&str) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        editor.update(cx, |ed, cx| {
            let raw = ed.value().to_string();
            let formatted = formatter(&raw);
            if formatted == raw {
                ed.focus(window, cx);
                return;
            }

            let prev_pos = ed.cursor_position();
            let prev_scroll = ed.scroll_offset();
            let prev_scroll_y = ed.scroll_y_f64();
            let line_h = ed
                .line_height()
                .map(|h| f64::from(f32::from(h)))
                .unwrap_or(0.0);

            let old_lines: Vec<&str> = raw.split('\n').collect();
            let new_lines: Vec<&str> = formatted.split('\n').collect();
            let old_line_idx = (prev_pos.line as usize).min(old_lines.len().saturating_sub(1));
            let old_trimmed = old_lines
                .get(old_line_idx)
                .map(|l| l.trim())
                .unwrap_or("");

            // 优先在原行号附近 ±24 行内锚定相同代码行（抵消格式化增删空行导致的漂移）
            let mut target_line = old_line_idx.min(new_lines.len().saturating_sub(1));
            if !old_trimmed.is_empty() && !new_lines.is_empty() {
                for delta in 0..=24usize {
                    if let Some(up) = old_line_idx.checked_sub(delta)
                        && up < new_lines.len()
                        && new_lines[up].trim() == old_trimmed
                    {
                        target_line = up;
                        break;
                    }
                    let down = old_line_idx.saturating_add(delta);
                    if delta > 0 && down < new_lines.len() && new_lines[down].trim() == old_trimmed
                    {
                        target_line = down;
                        break;
                    }
                }
            }

            let max_col = new_lines
                .get(target_line)
                .map(|l| l.encode_utf16().count() as u32)
                .unwrap_or(0);
            let mut target_pos = prev_pos;
            target_pos.line = target_line as u32;
            target_pos.character = prev_pos.character.min(max_col);

            let line_delta = (target_line as isize) - (old_line_idx as isize);
            let next_scroll_y = if line_h > 0.5 {
                (prev_scroll_y - (line_delta as f64) * line_h).min(0.0)
            } else {
                prev_scroll_y.min(0.0)
            };

            ed.replace_all(formatted, window, cx);
            ed.set_cursor_position(target_pos, window, cx);
            ed.set_scroll_offset(point(prev_scroll.x, px(next_scroll_y as f32)), cx);
            ed.set_scroll_y_f64(next_scroll_y, cx);
        });
    }

    pub(crate) fn run_sql_editor_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (target_sql, is_partial) = {
            let ed = self.sheet.sql_editor.read(cx);
            let sel = ed.selected_text().to_string();
            if !sel.trim().is_empty() {
                (sel, true)
            } else {
                (ed.value().to_string(), false)
            }
        };
        let trimmed = target_sql.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let tag = if is_partial { "选中片段" } else { "SQL 查询" };
        self.apply_action(
            WorkbenchAction::ExecuteSheetSql {
                sql: trimmed,
                summary_tag: Some(tag.into()),
            },
            "用户",
            window,
            cx,
        );
    }

    pub(crate) fn toggle_sql_line_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet.sql_editor.update(cx, |ed, cx| {
            let text = ed.value().to_string();
            let sel = ed.selected_range();
            let len = text.len();
            let start_b = sel.start.min(len);
            let end_b = sel.end.min(len);

            let line_start = text[..start_b].rfind('\n').map(|p| p + 1).unwrap_or(0);
            let line_end = if end_b > start_b && text.as_bytes().get(end_b - 1) == Some(&b'\n') {
                end_b - 1
            } else {
                text[end_b..]
                    .find('\n')
                    .map(|rel| end_b + rel)
                    .unwrap_or(len)
            };

            let slice = &text[line_start..line_end];
            let lines: Vec<&str> = slice.split('\n').collect();
            let non_empty_all_commented = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim_start().starts_with("--"));

            let toggled: Vec<String> = lines
                .iter()
                .map(|line| {
                    if line.trim().is_empty() {
                        (*line).to_string()
                    } else if non_empty_all_commented {
                        let indent_len = line.len() - line.trim_start().len();
                        let indent = &line[..indent_len];
                        let rest = &line[indent_len..];
                        let stripped = rest
                            .strip_prefix("-- ")
                            .or_else(|| rest.strip_prefix("--"))
                            .unwrap_or(rest);
                        format!("{}{}", indent, stripped)
                    } else {
                        format!("-- {}", line)
                    }
                })
                .collect();

            let prev_scroll = ed.scroll_offset();
            let prev_scroll_y = ed.scroll_y_f64();
            let replacement = toggled.join("\n");
            let next_full = format!("{}{}{}", &text[..line_start], replacement, &text[line_end..]);
            let next_sel_end = line_start + replacement.len();
            ed.replace_all(next_full, window, cx);
            ed.set_selected_range(line_start..next_sel_end, cx);
            ed.set_scroll_offset(prev_scroll, cx);
            ed.set_scroll_y_f64(prev_scroll_y, cx);
            ed.focus(window, cx);
        });
        cx.notify();
    }
}
