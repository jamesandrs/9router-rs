use router_translator::value::Value;

/// One Zen session identity, persisted as `zen-identity.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub session: String,
    pub project: String,
    pub parent: String,
    pub rotated: bool,
    pub supersedes: String,
}

impl Identity {
    /// Serialize as the identity file: Go `json.MarshalIndent`
    /// (2-space, field order, `omitempty`, HTML escaping).
    #[must_use]
    pub fn to_file_json(&self) -> String {
        fn esc(s: &str) -> String {
            // Go encoding/json string with HTML escaping on.
            Value::from(s)
                .to_json_string()
                .replace('<', "\\u003c")
                .replace('>', "\\u003e")
                .replace('&', "\\u0026")
        }
        let mut lines = vec![
            format!("  \"session\": {}", esc(&self.session)),
            format!("  \"project\": {}", esc(&self.project)),
        ];
        if !self.parent.is_empty() {
            lines.push(format!("  \"parent\": {}", esc(&self.parent)));
        }
        if self.rotated {
            lines.push("  \"rotated\": true".to_string());
        }
        if !self.supersedes.is_empty() {
            lines.push(format!("  \"supersedes\": {}", esc(&self.supersedes)));
        }
        format!("{{\n{}\n}}", lines.join(",\n"))
    }

    /// Parse the identity file with Go `json.Unmarshal` semantics:
    /// case-insensitive keys, last duplicate wins, `null` leaves the
    /// zero value, unknown fields ignored, type mismatch fails.
    #[must_use]
    pub fn from_file_json(text: &str) -> Option<Identity> {
        let value = Value::parse(text).ok()?;
        let Value::Object(members) = value else {
            return None;
        };
        let mut identity = Identity::default();
        for (key, val) in &members {
            let field = key.to_ascii_lowercase();
            match field.as_str() {
                "session" | "project" | "parent" | "supersedes" => {
                    let slot = match field.as_str() {
                        "session" => &mut identity.session,
                        "project" => &mut identity.project,
                        "parent" => &mut identity.parent,
                        _ => &mut identity.supersedes,
                    };
                    match val {
                        Value::String(s) => slot.clone_from(s),
                        Value::Null => {}
                        _ => return None,
                    }
                }
                "rotated" => match val {
                    Value::Bool(b) => identity.rotated = *b,
                    Value::Null => {}
                    _ => return None,
                },
                _ => {}
            }
        }
        Some(identity)
    }
}
