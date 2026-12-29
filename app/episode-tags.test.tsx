import { expect, test } from "bun:test"
import { renderToStaticMarkup } from "react-dom/server"
import { EpisodeTags } from "./src/day/episode-tags"
import { account, episodeFilterOptions, filterAccount, total } from "./src/lib/day"
import type { DayResponse, MergedEpisode, MergedTask } from "./src/server/day"

const minute = 60_000
const window = { start: 0, end: 60 * minute }
const iso = (minutes: number) => new Date(minutes * minute).toISOString()
const interval = { start: iso(0), end: iso(60) }
const day: DayResponse = {
  window: interval, observed_through: null, coverage: [], lanes: [], points: [], activity: [], aggregates: [],
  revisions: [], windows: [{ ...interval, canonical_revision: 1 }],
}

function episode(id: string, from: number, project?: string, apps?: string[]): MergedEpisode {
  const span = { start: iso(from), end: iso(from + 10) }
  return {
    id, title: id, description: "", ...span, intervals: [span], project, apps, claims: [], evidence: [from],
    confidence: 1, citations: [], revision_ids: [1], sources: [], merged: true,
  }
}

function task(id: string, goal: string, episode_ids: string[]): MergedTask {
  return {
    id, title: id, description: "", goal, episode_ids, ...interval, intervals: [interval],
    confidence: 1, open: false, revision_ids: [1],
  }
}

for (const path of ["merged", "legacy"]) {
  test(`${path} accounts normalize tags and support older untagged episodes`, () => {
    const episodes = [episode("tagged", 0, " Atlas ", [" Code", "", "code ", "Mail"]), episode("old", 10)]
    const interpretation = { window: interval, episodes, tasks: [], summary: "Recap" }
    const revisions = [{ revision_id: 1, has_agent_run: false, model: null, interpretation }]
    const input = path === "merged" ? { ...day, episodes } : { ...day, revisions }
    const acc = account(input, window, window.end)
    expect(acc.episodes.map(({ merged, project, apps }) => ({ merged, project, apps }))).toEqual([
      { merged: path === "merged", project: "Atlas", apps: ["Code", "Mail"] },
      { merged: path === "merged", project: null, apps: [] },
    ])
  })
}

test("badges label the project and apps, mark search matches, and never nest controls in a link", () => {
  const tags = renderToStaticMarkup(<EpisodeTags project="Atlas" apps={["Code", "Mail"]} terms={["code"]} />)
  expect(tags).toContain('data-tone="primary"><span class="sr-only">Project: </span>Atlas')
  expect(tags).toContain('data-tone="neutral"><span class="sr-only">App: </span><mark class="hit">Code</mark>')
  expect(tags).toContain('data-tone="neutral"><span class="sr-only">App: </span>Mail')
  expect(tags).not.toMatch(/<button|<a\b/)
  expect(renderToStaticMarkup(<EpisodeTags />)).toBe("")
  expect(renderToStaticMarkup(<EpisodeTags project=" " apps={[" "]} />)).toBe("")
})

test("Day filters keep the first chip spelling and total all case variants", () => {
  const episodes = [episode("draft", 0, "Slugs", ["GitHub"]), episode("ship", 10, "slugs", ["github"]), episode("other", 20)]
  const acc = account({ ...day, episodes }, window, window.end)
  const { projects, apps, project, app } = episodeFilterOptions(acc.episodes, { project: "slugs", app: "github" })
  expect(projects).toEqual(["Slugs"])
  expect(apps).toEqual(["GitHub"])
  expect({ project, app }).toEqual({ project: "Slugs", app: "GitHub" })
  for (const filter of [{ project }, { app }, { project, app }]) {
    const visible = filterAccount(acc, filter)
    expect(visible.episodes.map((e) => e.id)).toEqual(["draft", "ship"])
    expect(total(visible.episodes.flatMap((e) => e.spans))).toBe(20 * minute)
  }
})

test("combined filters prune empty tasks and goals and recompute times, citations and loose episodes", () => {
  const episodes = [
    episode("plan", 0, "Atlas", ["Mail"]), episode("fix", 10, "Atlas", ["Code"]),
    episode("ship", 15, "Atlas", ["Code", "Terminal"]), episode("review", 30, "Beacon", ["Code"]),
    episode("read", 40),
  ]
  const tasks = [task("work", "Release", ["plan", "fix"]), task("discuss", "Release", ["read"]), task("audit", "QA", ["review"])]
  const acc = account({ ...day, episodes, tasks }, window, window.end)
  const visible = filterAccount(acc, { project: "Atlas", app: "Code" })
  expect(visible.episodeCount).toBe(2)
  expect(total(visible.episodes.flatMap((e) => e.spans))).toBe(15 * minute)
  expect(visible.loose.map((e) => e.id)).toEqual(["ship"])
  expect(visible.goals.map((g) => g.title)).toEqual(["Release"])
  const goal = visible.goals[0]
  expect(goal.tasks.map((t) => t.key)).toEqual(["work"])
  expect(goal.tasks[0].episodes.map((e) => e.id)).toEqual(["fix"])
  expect(goal.spans).toEqual([{ start: 10 * minute, end: 20 * minute }])
  expect(goal.cites).toEqual([{ id: 10, revision: 1 }])
  expect(visible.notes).toBe(acc.notes)
  expect(filterAccount(acc, { project: "Beacon", app: "Mail" })).toMatchObject({ episodeCount: 0, goals: [], tasks: [], loose: [] })
  expect(filterAccount(acc, { app: "Code" }).episodeCount).toBe(3)
  expect(filterAccount(acc, {})).toBe(acc)
  expect(acc.episodeCount).toBe(5)
})
