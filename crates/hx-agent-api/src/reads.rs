use super::*;
pub fn tools() -> Vec<Tool> {
    let mut all = vec![];
    for (name, title, description) in [
        (
            "get_status",
            "Home status",
            "Discover Mac and phone devices, kinds, first and last observations, last upload and reported blocks. Start here for coverage.",
        ),
        (
            "get_timeline",
            "Activity timeline",
            "What happened on Mac and phones. Includes current events, written windows and windows awaiting write-up. Missing windows mean unknown activity.",
        ),
        (
            "search",
            "Search Hyperthymesia",
            "Find words in Mac or phone evidence, screen text, metadata and write-ups. Use field window_title to search only titles. Query is literal text. Open the result with get_record.",
        ),
        (
            "get_health",
            "Apple Health",
            "Omit measure to discover Health measures. Use steps or workout, optionally activity e.g. Running. Newest first. Hourly totals come from HealthKit. Average daily totals use only observed days. No samples means unknown. For steps use format summary. Raw samples must never be summed.",
        ),
        (
            "list_records",
            "List original records",
            "Discover raw evidence IDs including superseded observations, deletions, OCR and live snapshots. Full count in coverage.matching_records. Newest first. Use get_record with id for full data.",
        ),
        (
            "get_record",
            "Open record",
            "Read one evidence id in full including captured text and linked media. Use blob with its sha256 to read base64 data. Follow cursor to reassemble long records. Write-up IDs start with revision:.",
        ),
    ] {
        let mut fields = json!({"cursor":{"type":"string","description":"next_cursor from the previous page with identical filters"}});
        if name != "get_record" {
            fields["limit"] = json!({"type":"integer","minimum":1,"description":"Requested rows on this page. Totals cover the full range."});
        }
        if !matches!(name, "get_status" | "get_record") {
            for (key, meaning) in [("from", "Inclusive start"), ("to", "Exclusive end")] {
                fields[key] = json!({"type":"string","description":format!("{meaning}, RFC3339 with offset or YYYY-MM-DD at local midnight. Omit for unbounded.")});
            }
            fields["time_zone"] = json!({"type":"string","description":"IANA zone for dates and calendar days. Defaults to the selected phone or home zone."});
            fields["device"] = json!({"type":"string","description":"Device name or ID from get_status. Default all."});
        }
        if matches!(name, "list_records" | "search" | "get_timeline") {
            fields["source"] = json!({"type":"string","description":"Exact connector from get_status, e.g. ios:…"});
            fields["kind"] = json!({"type":"string","description":"Record kind e.g. focus.span, health.sample, screen_time or revision."});
        }
        let required: &[&str] = match name {
            "get_record" => {
                fields["id"] = json!({"type":["string","integer"]});
                fields["blob"] = json!({"type":"string"});
                &["id"]
            }
            "search" => {
                fields["field"] = json!({"type":"string","enum":["window_title"],"description":"Search just window titles. Omit for all fields."});
                fields["query"] = json!({"type":"string"});
                &["query"]
            }
            "get_health" => {
                fields["measure"] = json!({"type":"string"});
                fields["format"] = json!({"type":"string","enum":["summary","records"],"description":"Daily summary by default. Workouts and explicit limits default to records. Use summary for monthly averages. No need to page for totals."});
                fields["activity"] = json!({"type":"string","description":"Workout title"});
                &[]
            }
            _ => &[],
        };
        let output = json!({"type":"object","properties":{
            "as_of":{"type":"string"},"recorded_data":{"type":"string"},
            "showing":{"type":"object"},"coverage":{"type":"object"},"rows":{"type":"array","items":{"type":"object"}},
            "record":{"type":"object"},"fragment":{"type":"string"},"encoding":{"type":"string"},"next_cursor":{"type":"string"}
        },"required":["as_of"]});
        all.push(
            Tool::new(name, description, input_schema(fields, required))
                .with_title(title)
                .with_raw_output_schema(Arc::new(output.as_object().unwrap().clone()))
                .with_annotations(hints(title, true)),
        );
    }
    all
}
