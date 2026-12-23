//! The same inputs drive the CLI, stdio and HTTP tools.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub device: Option<String>,
    pub settings: Option<Map<String, Value>>,
    pub schedule: Option<Schedule>,
    pub threshold: Option<Map<String, Value>>,
    pub remove: Option<i64>,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub start: String,
    pub end: String,
    pub repeats: bool,
    pub warning_minutes: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    pub device: Option<String>,
    pub request_id: String,
    pub sample: Map<String, Value>,
}

pub fn tools(phones: &[Phone]) -> Vec<Tool> {
    let device = device_input(phones, "Phone name.");
    let settings = json!({"type":"object","description":concat!(
        "Use one or more ManagedSettings properties. hide: bundle ID array. domains: domain array. filter: specific, auto or all. exceptDomains: domain array. ",
        "shieldApps, shieldDomains, categories, webCategories, exceptApps, exceptSites: arrays of bundle IDs, domains or localized category names. Use [\"*\"] for all categories. ",
        "Boolean keys: lockAccounts, denyAppInstallation, denyAppRemoval, denyInAppPurchases, requirePasswordForPurchases, lockAppCellularData, lockCellularPlan, lockESIM, requireAutomaticDateAndTime, denyAddingFriends, denyMultiplayerGaming, denyBookstoreErotica, denyExplicitContent, denyMusicService, lockPasscode, denyAutoFill, denySiri. ",
        "Integers: maximumRating, maximumMovieRating, maximumTVShowRating. cookiePolicy: never, currentWebsite, visitedWebsites, always."
    )});
    let screen = Tool::new("set_screen_time",
        "Add an independent iPhone rule, optionally scheduled or activated by an activity threshold. For example settings {domains:[\"reddit.com\"]} or {categories:[\"Social\"]}. Shields and thresholds require Apple tokens on the phone. Remove by change_id or clear every Screen Time rule and hidden app. Check get_action for the phone's result.",
        input_schema(json!({
            "device":device, "settings":settings,
            "schedule":{"type":"object","description":"Phone local start and end (HH:mm or yyyy-MM-ddTHH:mm), repeats boolean, optional warning_minutes. At least 15 minutes. Use dated times for tonight."},
            "threshold":{"type":"object","description":"minutes, optional apps (bundle IDs), categories, domains arrays and includesPastActivity boolean. Defaults to a daily interval when schedule is absent. Settings take effect at the threshold."},
            "remove":{"type":"integer","description":"Change ID of a rule to undo."},
            "clear":{"type":"boolean","description":"Undo all Screen Time controls including hidden apps."}
        }), device_required(phones)))
        .with_title("Set Screen Time")
        .with_annotations(hints("Set Screen Time", false));
    let mut required = device_required(phones).to_vec();
    required.extend(["request_id", "sample"]);
    let health = Tool::new("write_health",
        "Save an Apple Health sample or delete one this app wrote. Use a unique request_id per entry, reused on retry. Check get_action for the saved UUID or Apple's error.",
        input_schema(json!({
            "device":device,"request_id":{"type":"string"},
            "sample":{"type":"object","description":concat!(
                "type: HealthKit identifier or suffix. Quantity e.g. {type: DietaryWater, value: 500, unit: mL}. Category: SleepAnalysis or MindfulSession with numeric value. Optional start/end ISO8601 with offset, metadata object. ",
                "Workout: activity (HKWorkoutActivityType number), start/end, optional kcal, meters. WorkoutRoute: workout_uuid and points [{latitude,longitude,at,altitude?,horizontalAccuracy?,verticalAccuracy?}]. HeartbeatSeries: start and beats [{seconds,gap?}]. Quantity series: unit, start, series [{at,end?,value}]. Food or BloodPressure: samples array. StateOfMind: kind, valence, labels, associations. GAD7 or PHQ9: answers. Audiogram: points. CDA: data (base64). Glasses or Contacts: left/right lens objects. For deletion include delete_uuid and original type."
            )}
        }), &required))
        .with_title("Write Apple Health")
        .with_annotations(ToolAnnotations::from_raw(Some("Write Apple Health".into()),Some(false),Some(true),Some(true),Some(false)));
    vec![screen, health]
}
