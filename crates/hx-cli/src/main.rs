//! hx and the Claude Desktop bridge share the server's tool contracts.
mod client;
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};

type Result<T> = std::result::Result<T, Error>;
struct Error(u8, String);
fn usage(msg: impl Into<String>) -> Error {
    Error(2, msg.into())
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self(1, e.to_string())
    }
}
impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Self(1, e.to_string())
    }
}

const COMMANDS: &[(&str, &str, &str)] = &[
    ("status", "get_status", ""),
    ("timeline", "get_timeline", ""),
    ("search", "search", "query"),
    ("screen-time", "get_screen_time", ""),
    ("health", "get_health", "measure"),
    ("records", "list_records", ""),
    ("record", "get_record", "id"),
    ("block", "block_apps", "apps"),
    ("unblock", "unblock_apps", "apps"),
    ("control", "set_screen_time", "settings"),
    ("write-health", "write_health", "sample"),
    ("action", "get_action", "change_id"),
    ("actions", "list_actions", "query"),
    ("run", "run_action", "name"),
];
const HELP: &str = "hx — Hyperthymesia for scripts and agents

hx connect '<one-time link>'       Use HX_TOKEN and HX_URL instead for an existing login
hx status                           Discover devices, sources and dates
hx timeline --from DAY --to DAY     End is exclusive. Use --time-zone America/New_York
hx search WORDS [--field window_title]
hx screen-time --group-by day --start-date DAY --end-date DAY  (inclusive)
hx health [MEASURE] [--format summary|records]
hx records [--kind KIND] [--all]    Follow next_cursor with --cursor or --all
hx record ID [--blob SHA256] [--all]
hx block APP... [--device NAME] [--dry-run]
hx unblock APP... | --all
hx control [SETTINGS_JSON] [--schedule JSON] [--threshold JSON] | --remove ID | --clear
hx write-health SAMPLE_JSON --request-id ID
hx action [CHANGE_ID]
hx actions [QUERY]                  List owner controls with parameter descriptions
hx run NAME [--arguments JSON|-] [--device NAME] [--all]
hx schema [COMMAND]                 Show the MCP schema, including all named flags
hx mcp                              Serve Claude Desktop over JSON-RPC stdio

Use --json for compact JSON. With --all each page is one JSON line.
Use --raw with --all to concatenate export or record fragments.
Use --input JSON or --input - to supply a complete MCP arguments object.
Login file defaults to ~/.config/hx/login.json. Override with HX_CONFIG.
Exit 0 done, 2 usage, 3 login, 4 missing, 5 unconfirmed, 1 other error.";
fn schema(cmd: &str) -> Result<(Value, &'static str)> {
    let (_, name, pos) = COMMANDS
        .iter()
        .find(|(c, n, _)| cmd == *c || cmd == *n)
        .ok_or_else(|| usage("Unknown command. Use hx --help."))?;
    let tool = hx_agent_api::tools(&[])
        .into_iter()
        .find(|t| t.name == *name)
        .expect("shared tool schema");
    Ok((json!(tool), *pos))
}
fn input(s: &str) -> Result<Value> {
    let v: Value = if s == "-" {
        serde_json::from_reader(io::stdin())
    } else {
        serde_json::from_str(s)
    }
    .map_err(|e| usage(format!("Expected JSON. {e}")))?;
    if !v.is_object() {
        return Err(usage("Expected a JSON object."));
    }
    Ok(v)
}
fn value(spec: &Value, s: String) -> Result<Value> {
    match spec["type"].as_str() {
        Some("integer") => s
            .parse::<i64>()
            .map(|n| json!(n))
            .map_err(|_| usage("Expected an integer.")),
        Some("object") => input(&s),
        Some("array") => Ok(json!([s])),
        _ => Ok(json!(s)),
    }
}
struct Invocation {
    name: String,
    args: Value,
    all: bool,
    raw: bool,
    dry: bool,
}
fn parse(cmd: &str, words: Vec<String>) -> Result<Invocation> {
    let (tool, pos) = schema(cmd)?;
    let name = tool["name"].as_str().unwrap().to_string();
    let fields = &tool["inputSchema"]["properties"];
    let mut args = json!({});
    let (mut all, mut raw, mut dry) = (false, false, false);
    let mut words = words.into_iter();
    let mut positional = vec![];
    while let Some(word) = words.next() {
        if word == "--" {
            positional.extend(words);
            break;
        }
        let Some(flag) = word.strip_prefix("--") else {
            positional.push(word);
            continue;
        };
        match flag {
            "dry-run" => {
                dry = true;
                continue;
            }
            "raw" => {
                raw = true;
                continue;
            }
            "all" if name != "unblock_apps" => {
                all = true;
                continue;
            }
            "input" => {
                let obj = input(
                    &words
                        .next()
                        .ok_or_else(|| usage("Supply --input JSON or -."))?,
                )?;
                args.as_object_mut()
                    .unwrap()
                    .extend(obj.as_object().unwrap().clone());
                continue;
            }
            _ => {}
        }
        let key = match flag {
            "by" if name == "get_screen_time" => "group_by".into(),
            "app" if name == "get_screen_time" => "apps".into(),
            _ => flag.replace('-', "_"),
        };
        let spec = fields
            .get(&key)
            .ok_or_else(|| usage(format!("Unknown option --{flag}. Use hx schema {cmd}.")))?;
        if spec["type"] == "boolean" {
            args[key] = json!(true);
            continue;
        }
        let s = words
            .next()
            .ok_or_else(|| usage(format!("Supply a value for --{flag}.")))?;
        if spec["type"] == "array"
            && let Some(v) = args[&key].as_array_mut()
        {
            v.push(json!(s));
            continue;
        }
        args[key] = value(spec, s)?;
    }
    if !positional.is_empty() {
        if pos.is_empty() || args.get(pos).is_some() {
            return Err(usage("Unexpected positional argument."));
        }
        args[pos] = match pos {
            "apps" => json!(positional),
            "query" => json!(positional.join(" ")),
            _ if positional.len() == 1 => value(&fields[pos], positional.remove(0))?,
            _ => return Err(usage("Supply one value. See hx --help.")),
        };
    }
    for req in tool["inputSchema"]["required"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let key = req.as_str().unwrap();
        if args.get(key).is_none() {
            return Err(usage(format!("Supply {key}. See hx schema {cmd}.")));
        }
    }
    if all && fields.get("cursor").is_none() {
        return Err(usage("This command does not page."));
    }
    Ok(Invocation {
        name,
        args,
        all,
        raw,
        dry,
    })
}
fn print_json(data: &Value, compact: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if compact {
        writeln!(out, "{data}")?
    } else {
        writeln!(out, "{data:#}")?
    }
    Ok(())
}
async fn run(mut words: Vec<String>, compact: bool) -> Result<u8> {
    words.retain(|s| s != "--json");
    if words.is_empty() || words[0] == "--help" || words[0] == "help" || words[0] == "-h" {
        if compact {
            print_json(&json!({"help":HELP}), true)?
        } else {
            println!("{HELP}")
        }
        return Ok(0);
    }
    let cmd = words.remove(0);
    if cmd == "schema" || words.iter().any(|w| w == "--help" || w == "-h") {
        let target = if cmd == "schema" {
            words.first().map(String::as_str)
        } else {
            Some(cmd.as_str())
        };
        let result = match target {
            None => json!(hx_agent_api::tools(&[])),
            Some("connect" | "mcp" | "schema" | "--help") => json!({"help":HELP}),
            Some(c) => schema(c)?.0,
        };
        print_json(&result, compact)?;
        return Ok(0);
    }
    if cmd == "connect" {
        if words.len() != 1 {
            return Err(usage("Supply one agent link."));
        }
        print_json(&client::connect(&words[0]).await?, compact)?;
        return Ok(0);
    }
    if cmd == "mcp" {
        if !words.is_empty() {
            return Err(usage("Use hx mcp."));
        }
        client::Home::load()?.bridge().await?;
        return Ok(0);
    }
    let Invocation {
        name,
        mut args,
        all,
        raw,
        dry,
    } = parse(&cmd, words)?;
    if dry {
        print_json(
            &json!({"dry_run":true,"name":name,"arguments":args}),
            compact,
        )?;
        return Ok(0);
    }
    let home = client::Home::load()?;
    loop {
        let data = home.tool(&name, &args).await?;
        let code = hx_agent_api::exit_status(&data);
        if raw && let Some(part) = data["fragment"].as_str() {
            io::stdout().write_all(part.as_bytes())?;
            if !all && let Some(next) = data["next_cursor"].as_str() {
                eprintln!("next_cursor {next}")
            }
        } else {
            print_json(&data, compact || all)?
        }
        if !all || code != 0 || data["next_cursor"].is_null() {
            return Ok(code);
        }
        args["cursor"] = data["next_cursor"].clone();
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let words: Vec<_> = env::args().skip(1).collect();
    let compact = words.iter().any(|w| w == "--json");
    match run(words, compact).await {
        Ok(code) => ExitCode::from(code),
        Err(Error(code, msg)) => {
            if compact {
                eprintln!("{}", json!({"error":{"message":msg,"exit":code}}))
            } else {
                eprintln!("{msg}")
            }
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn command(s: &str) -> Invocation {
        let mut words = s.split_whitespace();
        parse(words.next().unwrap(), words.map(str::to_owned).collect())
            .unwrap_or_else(|e| panic!("{}", e.1))
    }

    #[test]
    fn schema_covers_every_tool() {
        let tools = hx_agent_api::tools(&[]);
        assert_eq!(tools.len(), COMMANDS.len());
        for tool in tools {
            assert_eq!(schema(&tool.name).ok().unwrap().0, json!(tool));
        }
    }
    #[test]
    fn accepts_flags_from_schemas_and_preserves_types() {
        assert_eq!(command("action 10").args, json!({"change_id":10}));
        assert_eq!(
            command("screen-time --by day --app A --app B --start-hour 0").args,
            json!({"group_by":"day","apps":["A","B"],"start_hour":0})
        );
        assert_eq!(
            command("run rename --arguments {\"id\":\"x\",\"name\":null}").args,
            json!({"name":"rename","arguments":{"id":"x","name":null}})
        );
        assert_eq!(
            command("search many words --limit 4").args,
            json!({"query":"many words","limit":4})
        );
        assert!(parse("status", vec!["--made-up".into()]).is_err());
        assert!(parse("record", vec![]).is_err());
    }
    #[test]
    fn unblock_all_is_an_action_not_a_page_flag() {
        let call = command("unblock --all");
        assert!(!call.all);
        assert_eq!(call.args, json!({"all":true}));
        assert!(command("records --all").all);
        assert!(command("block org.example --dry-run").dry);
    }
}
