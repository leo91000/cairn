use super::*;
use gpui_kit::{Image, ObjectFit, img};
use std::sync::Arc;

pub enum Preview {
    Image(Arc<Image>),
    Text(String),
    Player(media::Player),
    Pdf(media::Pdf),
}

// A message may name artifacts of this conversation only. Resolve references
// against the loaded inventory; never use a message URL as an API endpoint.
pub fn references<'a>(message: &str, chat: &str, inventory: &'a [V]) -> Vec<&'a V> {
    let mut matched = Vec::new();
    for token in message.split("](").skip(1) {
        let Some((href, _)) = token.split_once(')') else {
            continue;
        };
        let Some(id) = href
            .strip_prefix("artifact:")
            .or_else(|| href.strip_prefix(&format!("/api/chats/{chat}/artifacts/")))
        else {
            continue;
        };
        if let Some(file) = inventory
            .iter()
            .find(|f| f["chatId"] == chat && f["id"] == id)
        {
            matched.push(file);
        }
    }
    matched
}

impl Cairn {
    pub fn file_card(&self, chat: &str, file: &V, cx: &mut Cx) -> Div {
        let Ok(key) = catalog::segment(text(&file["id"])) else {
            return muted(cx, "Unavailable file");
        };
        let path = format!("/chats/{chat}/artifacts/{key}");
        let download = format!("{path}?download=1");
        let name = text(&file["name"]).to_owned();
        let kind = text(&file["kind"]).to_owned();
        let mut actions = row().child(button(
            cx,
            format!("save-{key}"),
            format!("Save {name}"),
            false,
            move |s, w, c| s.save(download.clone(), &name, w, c),
        ));
        if matches!(
            kind.as_str(),
            "image" | "markdown" | "code" | "audio" | "video" | "pdf"
        ) || text(&file["mediaType"]).starts_with("text/")
        {
            let path = path.clone();
            let id = key.clone();
            actions = actions.child(button(
                cx,
                format!("preview-{key}"),
                "Preview",
                false,
                move |s, w, c| {
                    let path = path.clone();
                    let id = id.clone();
                    let kind = kind.clone();
                    s.request(
                        w,
                        c,
                        move |api| api.preview(&path, &kind),
                        move |s, preview, _, _| s.preview = Some((id, preview)),
                    )
                },
            ));
        }
        if self.owner() {
            let public = file["visibility"] == "public";
            let title = if public {
                "Revoke public link"
            } else {
                "Enable public link"
            };
            let operation =
                json!({"name":title,"method":"PUT","path":format!("{path}/visibility")});
            actions = actions.child(button(
                cx,
                format!("share-{key}"),
                title,
                false,
                move |s, w, c| {
                    s.edit(
                        operation.clone(),
                        json!({"visibility":if public{"private"}else{"public"}}),
                        w,
                        c,
                    )
                },
            ));
            if let Some(link) = file["publicUrl"].as_str() {
                let link = link.to_owned();
                actions = actions.child(button(
                    cx,
                    format!("copy-link-{key}"),
                    "Copy link",
                    false,
                    move |_, _, c| c.write_to_clipboard(ClipboardItem::new_string(link.clone())),
                ))
            }
        }
        let mut block = card(cx)
            .child(text(&file["title"]).to_owned())
            .child(actions);
        if let Some((id, preview)) = &self.preview
            && *id == key
        {
            block = match preview {
                Preview::Image(data) => block.child(
                    img(data.clone())
                        .object_fit(ObjectFit::Contain)
                        .w_full()
                        .h(px(340.)),
                ),
                Preview::Text(data) => block.child(data.clone()),
                Preview::Player(p) => block.child(p.render(cx)),
                Preview::Pdf(p) => block.child(p.render(&key, cx)),
            };
            block = block.child(button(
                cx,
                "close-preview",
                "Close preview",
                false,
                |s, _, _| s.preview = None,
            ));
        }
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_media_stays_with_its_conversation() {
        let files = json!([{"id":"one","chatId":"room"},{"id":"two","chatId":"other"}]);
        let found = references(
            "![a](artifact:one) ![b](artifact:two) [c](/api/chats/other/artifacts/one)",
            "room",
            rows(&files),
        );
        assert_eq!(found, vec![&files[0]]);
    }
}
