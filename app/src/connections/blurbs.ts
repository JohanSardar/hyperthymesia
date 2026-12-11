import type { CatalogEntry } from "../server/connections"

/** One short line per source for people. The entry's own description stays the agent's brief. */
const blurbs: Record<string, string> = {
  slack: "Your messages and the conversations you're in",
  discord: "Messages in channels your bot can read",
  linear: "Issues assigned to you and their updates",
  todoist: "Your tasks and what you completed",
  asana: "Your tasks and the stories on them",
  clickup: "Your tasks, spaces and recent changes",
  notion: "Pages shared with your integration",
  airtable: "Records in the bases you share",
  raindrop: "Bookmarks you save",
  readwise: "Highlights from your books and articles",
  reader: "Documents you save to read later",
  listenbrainz: "Every song you listen to",
  spotify: "Tracks you played recently",
  oura: "Sleep, activity and readiness",
  fitbit: "Daily activity from your Fitbit",
  strava: "Your runs, rides and workouts",
  toggl: "Your time entries",
  clockify: "Your time entries across workspaces",
  gitlab: "Your events, projects and merge requests",
  sentry: "Issues in the projects you can see",
  jira: "Issues and worklogs in Jira Cloud",
  calcom: "Your bookings and meetings",
  "gmail-gws": "Your email, through the gws command line",
  "calendar-gws": "Your Google Calendar events",
  "drive-gws": "Files that changed in your Drive",
  "apple-bridge": "Calendar, reminders and health on this Mac",
}

function blurb(entry: CatalogEntry) {
  return blurbs[entry.id] ?? entry.description.split(/(?<=\.)\s/)[0].replace(/\.$/, "")
}

export { blurb }
