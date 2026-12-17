use super::*;

/// A pointer always addresses the current draft. Rebuilding the fields first
/// commits all pending edits, including those outside the branch being changed.
#[derive(Clone)]
pub enum Edit {
    Add(&'static str),
    Move(usize, isize),
    Remove(usize),
    Set(V),
    Tool(V),
    Handler,
}

pub fn change(body: &mut V, path: &str, edit: &Edit) -> Result<()> {
    let actor = body["definition"]["executionAgentId"].clone();
    let target = body.pointer_mut(path).ok_or("Missing rule field")?;
    match edit {
        Edit::Set(value) => *target = value.clone(),
        Edit::Tool(tool) => {
            target["instanceId"] = tool["instanceId"].clone();
            target["tool"] = tool["tool"].clone();
        }
        Edit::Handler => {
            if !rows(&target["steps"]).is_empty() {
                return Err("Remove the visual steps before switching to JavaScript.".into());
            }
            if target["handler"].is_object() {
                if !text(&target["code"]).is_empty()
                    || !rows(&target["handler"]["tools"]).is_empty()
                {
                    return Err("Clear the handler and its tools before switching to steps.".into());
                }
                target.as_object_mut().unwrap().remove("handler");
                target.as_object_mut().unwrap().remove("code");
            } else {
                if !text(&target["code"]).is_empty() {
                    return Err(
                        "Keep the existing source or clear it before switching to a handler."
                            .into(),
                    );
                }
                target["handler"] = json!({"tools":[]});
                target["code"] = json!("");
            }
        }
        Edit::Add(kind) => {
            let steps = target.as_array_mut().ok_or("Expected a step list")?;
            let key = format!("step_{}", &id()[..8]);
            let empty = json!({"type":"literal","value":""});
            let step = match *kind {
                "if" => json!({
                    "id":key,"type":"if",
                    "condition":{"type":"formula","expression":"true"},
                    "then":[],"otherwise":[],
                }),
                "forEach" => json!({
                    "id":key,"type":"forEach","itemName":"item",
                    "items":{"type":"formula","expression":"[]"},"body":[],
                }),
                _ => {
                    let action = match *kind {
                        "startAgent" => json!({"type":kind,"agentId":actor,"prompt":empty}),
                        "wait" => json!({"type":kind,"seconds":{"type":"literal","value":60}}),
                        "callTool" => json!({"type":kind,"instanceId":"","tool":"","input":{}}),
                        "storeValue" => json!({"type":kind,"name":"","scope":"rule","value":empty}),
                        "steerConversation" => json!({"type":kind,"key":empty,"message":empty}),
                        "cancelConversation" => json!({"type":kind,"key":empty}),
                        "answerQuestion" => json!({"type":kind,"key":empty,"answer":empty}),
                        _ => return Err("Unknown rule step".into()),
                    };
                    json!({"id":key,"type":"action","action":action})
                }
            };
            steps.push(step)
        }
        Edit::Move(index, offset) => {
            let steps = target.as_array_mut().ok_or("Expected steps")?;
            if let Some(other) = index.checked_add_signed(*offset)
                && other < steps.len()
                && *index < steps.len()
            {
                steps.swap(*index, other)
            }
        }
        Edit::Remove(index) => {
            let steps = target.as_array_mut().ok_or("Expected steps")?;
            if *index < steps.len() {
                steps.remove(*index);
            }
        }
    }
    Ok(())
}

pub fn control(cx: &mut Cx, path: &str, caption: &str, edit: Edit) -> impl IntoElement + use<> {
    let path = path.to_owned();
    let discriminator = match &edit {
        Edit::Tool(tool) => text(&tool["instanceId"]),
        Edit::Set(value) => value.as_str().unwrap_or_else(|| text(&value["instanceId"])),
        _ => "",
    };
    button(
        cx,
        format!("{path}-{caption}-{discriminator}"),
        caption,
        false,
        move |s, w, c| {
            let result = s.params.value(c).and_then(|mut data| {
                change(&mut data, &path, &edit)?;
                Ok(data)
            });
            match result {
                Ok(data) => {
                    s.params = form::Form::new(&data, w, c);
                    s.confirmed = false;
                    s.result = V::Null;
                    s.error.clear();
                }
                Err(error) => s.error = error,
            }
        },
    )
}

pub fn palette(path: &str, caption: &str, cx: &mut Cx) -> Div {
    let mut add = row();

    for (kind, name) in [
        ("startAgent", "+ Conversation"),
        ("callTool", "+ Tool"),
        ("wait", "+ Wait"),
        ("if", "+ Condition"),
        ("forEach", "+ Loop"),
        ("storeValue", "+ Value"),
        ("steerConversation", "+ Steer"),
        ("answerQuestion", "+ Answer"),
        ("cancelConversation", "+ Stop"),
    ] {
        add = add.child(control(cx, path, name, Edit::Add(kind)))
    }

    stack().child(muted(cx, caption)).child(add)
}

impl Cairn {
    pub fn validate_rule(&mut self, w: &mut Window, cx: &mut Cx) {
        let input = match self.params.value(cx) {
            Ok(input) => input,
            Err(e) => {
                self.error = e;
                return;
            }
        };
        let mut payload = json!({"definition":input["definition"]});
        if let Some(rule) = input.get("ruleId") {
            payload["ruleId"] = rule.clone()
        }
        self.request(
            w,
            cx,
            move |api| api.run(catalog::route("validateHookRule"), &payload),
            |s, result, _, _| {
                s.status = if rows(&result["problems"]).is_empty() {
                    "Validation passed."
                } else {
                    "Review the validation problems below."
                }
                .into();
                s.result = result;
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_nested_steps_without_changing_identity() {
        let mut data = catalog::schedule();
        change(&mut data, "/definition/steps", &Edit::Add("if")).unwrap();
        change(&mut data, "/definition/steps/1/then", &Edit::Add("wait")).unwrap();
        let id = data["definition"]["steps"][1]["then"][0]["id"].clone();
        change(&mut data, "/definition/steps", &Edit::Move(1, -1)).unwrap();
        assert_eq!(data["definition"]["steps"][0]["then"][0]["id"], id);
        assert!(change(&mut data, "/definition", &Edit::Handler).is_err());
    }
}
