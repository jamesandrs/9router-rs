use crate::json::value::Value;
use crate::responses::{base36_rand, get, mem, obj, str_val};

use super::{
    RespStreamItem, RespTextItem, ResponsesEncoder, ResponsesFlags, content_parts,
    hold_markdown_boundary,
};

impl ResponsesEncoder {
    /// Go `startReasoning` @`82f140b`: the reasoning item opens
    /// exactly once per stream. After it closes, later reasoning
    /// deltas still land on the same item (no second added/part
    /// pair, no second done), matching Go's single `ReasoningID`.
    pub(super) fn start_reasoning(&mut self) -> Vec<String> {
        if self.reasoning.is_some() {
            return Vec::new();
        }
        let item = RespTextItem {
            id: format!("rs_{}", base36_rand(10)),
            output_index: self.choice_index,
            // Orphan </think> text buffered before the item
            // opened is part of Go's ReasoningBuf at close.
            text: self.reasoning_buf.clone(),
            closed: false,
        };
        let out = vec![
            self.frame(
                "response.output_item.added",
                &obj(vec![
                    mem("output_index", Value::from(item.output_index)),
                    mem(
                        "item",
                        obj(vec![
                            mem("id", str_val(&item.id)),
                            mem("type", str_val("reasoning")),
                            mem("summary", Value::Array(Vec::new())),
                        ]),
                    ),
                ]),
            ),
            self.frame(
                "response.reasoning_summary_part.added",
                &obj(vec![
                    mem("item_id", str_val(&item.id)),
                    mem("output_index", Value::from(item.output_index)),
                    mem("summary_index", Value::from(0_i64)),
                    mem(
                        "part",
                        obj(vec![
                            mem("type", str_val("summary_text")),
                            mem("text", str_val("")),
                        ]),
                    ),
                ]),
            ),
        ];
        self.reasoning = Some(item);
        out
    }

    /// Go `emitReasoningDelta` @`82f140b`: unconditional once the
    /// text is non-empty — before the item ever opened (orphan
    /// `</think>`) it carries the zero id/index, and after close
    /// it still emits on the closed item.
    pub(super) fn emit_reasoning_delta(&mut self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        self.reasoning_buf.push_str(text);
        let (id, output_index) = self
            .reasoning
            .as_ref()
            .map_or_else(|| (String::new(), 0), |r| (r.id.clone(), r.output_index));
        if let Some(r) = &mut self.reasoning {
            r.text.push_str(text);
        }
        vec![self.frame(
            "response.reasoning_summary_text.delta",
            &obj(vec![
                mem("item_id", str_val(&id)),
                mem("output_index", Value::from(output_index)),
                mem("summary_index", Value::from(0_i64)),
                mem("delta", str_val(text)),
            ]),
        )]
    }

    /// Go `translateContent` @`82f140b`: visible delta text with
    /// any inline `<think>...</think>` block split out as
    /// reasoning. Only the first `<think>` is consumed (text
    /// before it joins the reasoning), the first `</think>`
    /// closes reasoning and later ones stay in the answer, and
    /// `in_thinking` carries an unclosed block across chunks.
    pub(super) fn translate_content(&mut self, delta: &Value) -> Vec<String> {
        let mut out = Vec::new();
        let (mut content, _) = content_parts(&get(delta, "content"));
        if content.is_empty() {
            return out;
        }
        if content.contains("<think>") {
            self.flags.set(ResponsesFlags::IN_THINKING, true);
            content = content.replacen("<think>", "", 1);
            out.extend(self.start_reasoning());
        }
        if content.contains("</think>") {
            let mut parts = content.splitn(2, "</think>");
            let think_part = parts.next().unwrap_or_default().to_string();
            let rest = parts.next().unwrap_or_default().to_string();
            out.extend(self.emit_reasoning_delta(&think_part));
            out.extend(self.close_reasoning());
            self.flags.set(ResponsesFlags::IN_THINKING, false);
            content = rest;
        }
        if self.flags.contains(ResponsesFlags::IN_THINKING) && !content.is_empty() {
            out.extend(self.emit_reasoning_delta(&content));
            return out;
        }
        if !content.is_empty() {
            // The answer starts, so thinking is over: reasoning
            // reported via fields never emits "</think>".
            out.extend(self.close_reasoning());
            out.extend(self.append_text(&content));
        }
        out
    }

    /// Go `emitTextContent`: prepend the held Markdown opener,
    /// hold back a trailing incomplete one, emit the rest.
    pub(super) fn append_text(&mut self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return self.emit_text_verbatim(text);
        }
        let combined = format!("{}{text}", self.msg_hold);
        let (emit, hold) = hold_markdown_boundary(&combined);
        let (emit, hold) = (emit.to_string(), hold.to_string());
        self.msg_hold = hold;
        self.emit_text_verbatim(&emit)
    }

    /// Go `emitMarkdownContent`: verbatim delta, no hold-back
    /// (close flush routes here so held bytes cannot re-hold).
    pub(super) fn emit_text_verbatim(&mut self, text: &str) -> Vec<String> {
        let mut out = Vec::new();
        if self.message.as_ref().is_some_and(|m| m.closed) && text.is_empty() {
            return out;
        }
        // Text after a tool call reuses the closed message
        // item/index (Go MsgItemAdded[idx] stays set; no fresh
        // item, no second done) — parity decision 2026-12-23.
        if self.message.is_none() {
            let item = RespTextItem {
                id: format!("msg_{}", base36_rand(10)),
                output_index: self.choice_index,
                text: String::new(),
                closed: false,
            };
            out.push(self.frame(
                "response.output_item.added",
                &obj(vec![
                    mem("output_index", Value::from(item.output_index)),
                    mem(
                        "item",
                        obj(vec![
                            mem("id", str_val(&item.id)),
                            mem("type", str_val("message")),
                            mem("status", str_val("in_progress")),
                            mem("role", str_val("assistant")),
                            mem("content", Value::Array(Vec::new())),
                        ]),
                    ),
                ]),
            ));
            out.push(self.frame(
                "response.content_part.added",
                &obj(vec![
                    mem("output_index", Value::from(item.output_index)),
                    mem("content_index", Value::from(0_i64)),
                    mem("item_id", str_val(&item.id)),
                    mem(
                        "part",
                        obj(vec![
                            mem("type", str_val("output_text")),
                            mem("text", str_val("")),
                            mem("annotations", Value::Array(Vec::new())),
                        ]),
                    ),
                ]),
            ));
            self.message = Some(item);
        }
        if !text.is_empty() {
            let (id, output_index) = self
                .message
                .as_ref()
                .map_or_else(|| (String::new(), 0), |m| (m.id.clone(), m.output_index));
            if let Some(m) = &mut self.message {
                m.text.push_str(text);
            }
            out.push(self.frame(
                "response.output_text.delta",
                &obj(vec![
                    mem("item_id", str_val(&id)),
                    mem("output_index", Value::from(output_index)),
                    mem("content_index", Value::from(0_i64)),
                    mem("delta", str_val(text)),
                ]),
            ));
        }
        out
    }

    pub(super) fn close_message(&mut self) -> Vec<String> {
        // Go closeMessage: flush a held Markdown opener as a
        // final delta first — a hold-only answer still gets its
        // item, and concatenated deltas equal the whole answer.
        let mut out = Vec::new();
        if !self.msg_hold.is_empty() {
            let hold = std::mem::take(&mut self.msg_hold);
            out.extend(self.emit_text_verbatim(&hold));
        }
        let Some(m) = &mut self.message else {
            return out;
        };
        if m.closed {
            return out;
        }
        m.closed = true;
        let (id, output_index, text) = (m.id.clone(), m.output_index, m.text.clone());
        let part = obj(vec![
            mem("type", str_val("output_text")),
            mem("text", str_val(&text)),
            mem("annotations", Value::Array(Vec::new())),
        ]);
        let item = obj(vec![
            mem("id", str_val(&id)),
            mem("type", str_val("message")),
            mem("status", str_val("completed")),
            mem("role", str_val("assistant")),
            mem("content", Value::Array(vec![part.clone()])),
        ]);
        self.items.push(RespStreamItem {
            output_index,
            item: item.clone(),
        });
        out.extend([
            self.frame(
                "response.output_text.done",
                &obj(vec![
                    mem("item_id", str_val(&id)),
                    mem("output_index", Value::from(output_index)),
                    mem("content_index", Value::from(0_i64)),
                    mem("text", str_val(&text)),
                ]),
            ),
            self.frame(
                "response.content_part.done",
                &obj(vec![
                    mem("output_index", Value::from(output_index)),
                    mem("content_index", Value::from(0_i64)),
                    mem("item_id", str_val(&id)),
                    mem("part", part),
                ]),
            ),
            self.frame(
                "response.output_item.done",
                &obj(vec![
                    mem("output_index", Value::from(output_index)),
                    mem("item", item),
                ]),
            ),
        ]);
        out
    }

    pub(super) fn close_reasoning(&mut self) -> Vec<String> {
        let Some(r) = &mut self.reasoning else {
            return Vec::new();
        };
        if r.closed {
            return Vec::new();
        }
        r.closed = true;
        let (id, output_index, text) = (r.id.clone(), r.output_index, r.text.clone());
        let part = obj(vec![
            mem("type", str_val("summary_text")),
            mem("text", str_val(&text)),
        ]);
        let item = obj(vec![
            mem("id", str_val(&id)),
            mem("type", str_val("reasoning")),
            mem("summary", Value::Array(vec![part.clone()])),
        ]);
        self.items.push(RespStreamItem {
            output_index,
            item: item.clone(),
        });
        vec![
            self.frame(
                "response.reasoning_summary_text.done",
                &obj(vec![
                    mem("item_id", str_val(&id)),
                    mem("output_index", Value::from(output_index)),
                    mem("summary_index", Value::from(0_i64)),
                    mem("text", str_val(&text)),
                ]),
            ),
            self.frame(
                "response.reasoning_summary_part.done",
                &obj(vec![
                    mem("output_index", Value::from(output_index)),
                    mem("summary_index", Value::from(0_i64)),
                    mem("item_id", str_val(&id)),
                    mem("part", part),
                ]),
            ),
            self.frame(
                "response.output_item.done",
                &obj(vec![
                    mem("output_index", Value::from(output_index)),
                    mem("item", item),
                ]),
            ),
        ]
    }
}
