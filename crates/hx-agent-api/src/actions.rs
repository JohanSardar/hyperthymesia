use super::*;

#[derive(Clone, Copy, Serialize)]
pub struct Action {
    pub name: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub description: &'static str,
}

pub fn catalog() -> impl Iterator<Item = Action> {
    include_str!("actions.txt").lines().map(|line| {
        let (route, description) = line.split_once('|').expect("action description");
        let mut parts = route.split_whitespace();
        Action {
            name: parts.next().unwrap(),
            method: parts.next().unwrap(),
            path: parts.next().unwrap(),
            description,
        }
    })
}

pub fn tools() -> [Tool; 2] {
    let output=Arc::new(json!({"type":"object","properties":{"as_of":{"type":"string"},"actions":{"type":"array","items":{"type":"object"}},"record":{"type":"object"},"fragment":{"type":"string"},"next_cursor":{"type":"string"},"status":{"type":"string"}}}).as_object().unwrap().clone());
    [
        Tool::new("list_actions","Discover all owner actions for Mac recording, settings, devices, phone sensors and sharing, connections, write-ups, backup, restore, erase, logins and server. Look up parameters before run_action.",input_schema(json!({"query":{"type":"string","description":"Optional literal match on action name or description. Omit for all."}}),&[]))
        .with_title("Find owner actions").with_raw_output_schema(output.clone()).with_annotations(hints("Find owner actions",true)),
        Tool::new("run_action","Perform an action from list_actions. Pass its name and an arguments object. Supply device for PHONE actions. A pending phone operation is not confirmed. Check phone_result with its id.",input_schema(json!({"name":{"type":"string"},"arguments":{"type":"object","description":"Fields from list_actions, including any path id. For reads use query parameters as fields."},"device":{"type":"string"},"cursor":{"type":"string","description":"Continue a paged read with the same arguments."}}),&["name"]))
        .with_title("Perform an owner action").with_raw_output_schema(output)
        .with_annotations(ToolAnnotations::from_raw(Some("Perform an owner action".into()),Some(false),Some(true),Some(false),Some(true)))
    ]
}
