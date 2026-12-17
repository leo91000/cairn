use super::*;
use std::collections::BTreeMap;

fn mention(value: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let start = value.get(..cursor)?.rfind('$')?;
    if value[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '\\'))
    {
        return None;
    }
    let token = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let query = &value[start + 1..cursor];
    if !query.chars().all(token) {
        return None;
    }
    let end = cursor + value[cursor..].chars().take_while(|c| token(*c)).count();
    Some((start, end, query.into()))
}

fn available(skills: &V, access: &V, project: &str) -> BTreeMap<String, String> {
    let mut visible = BTreeMap::new();
    for skill in rows(skills) {
        let scope = text(&skill["scope"]);
        let name = text(&skill["name"]);
        if skill["valid"] != true {
            continue;
        }
        if scope != "global"
            && if project.is_empty() {
                !access["projects"].is_null()
                    && !rows(&access["projects"]).contains(&skill["scope"])
            } else {
                scope != project
            }
        {
            continue;
        }
        let grant = format!("{scope}/{name}");
        if !access["skills"].is_null() && !rows(&access["skills"]).iter().any(|s| s == &grant) {
            continue;
        }
        if scope != "global" || !visible.contains_key(name) {
            visible.insert(name.into(), text(&skill["description"]).into());
        }
    }
    visible
}

impl Cairn {
    pub fn suggest(&mut self, cx: &mut Cx) {
        let draft = self.draft.read(cx);
        if self.suggestions.is_some() || mention(&draft.value(), draft.cursor()).is_none() {
            return;
        }
        let (agent, project) = match self.page {
            Page::New => (self.agent.clone(), self.project.clone()),
            Page::Chat(_) => (
                text(&self.data["chat"]["agentId"]).into(),
                text(&self.data["chat"]["projectId"]).into(),
            ),
            _ => return,
        };
        let api = self.api.clone();
        let generation = self.generation;
        let scope = (agent.clone(), project.clone());
        self.suggestions = Some(BTreeMap::new());
        let task = cx.background_executor().spawn(async move {
            let agents = api.get("/agents")?;
            let profile = rows(&agents["agents"])
                .iter()
                .find(|a| a["id"] == agent)
                .ok_or("Unknown agent")?;
            Ok::<_, String>(available(
                &api.get("/skills")?,
                &profile["access"],
                &project,
            ))
        });
        cx.spawn(async move |view, c| {
            let result = task.await;
            let _ = view.update(c, |s, c| {
                if s.generation == generation
                    && s.suggestions.is_some()
                    && (s.page != Page::New || (scope.0 == s.agent && scope.1 == s.project))
                {
                    s.suggestions = result.ok();
                    c.notify()
                }
            });
        })
        .detach()
    }

    pub fn skill_choices(&self, cx: &mut Cx) -> Div {
        let mut choices = row();
        let Some(skills) = &self.suggestions else {
            return choices;
        };
        let draft = self.draft.read(cx);
        let Some((_, _, query)) = mention(&draft.value(), draft.cursor()) else {
            return choices;
        };
        for name in skills.keys().filter(|name| name.contains(&query)).take(8) {
            let skill = name.clone();
            choices = choices.child(button(
                cx,
                format!("skill-{name}"),
                format!(" ${name}"),
                false,
                move |s, w, c| {
                    s.draft.update(c, |field, c| {
                        let mut value = field.value().to_string();
                        if let Some((start, end, _)) = mention(&value, field.cursor()) {
                            let replacement = format!("${skill} ");
                            let cursor = start + replacement.len();
                            value.replace_range(start..end, &replacement);
                            field.set_value(value, w, c);
                            field.set_selected_range(cursor..cursor, c);
                            field.focus(w, c);
                        }
                    })
                },
            ))
        }
        choices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_filtered_by_grant_and_project_and_shadow_global_names() {
        let skills = json!([{"name":"review","scope":"global","valid":true,"description":"global"},{"name":"review","scope":"app","valid":true,"description":"project"}]);
        assert_eq!(
            available(&skills, &json!({"skills":null}), "app")["review"],
            "project"
        );
        assert_eq!(
            available(&skills, &json!({"skills":["global/review"]}), "app")["review"],
            "global"
        );
        assert!(available(&skills, &json!({"skills":[]}), "app").is_empty());
        assert_eq!(mention("é $review", 6), Some((3, 10, "re".into())));
        assert!(mention("no$skill", 8).is_none());
    }
}
