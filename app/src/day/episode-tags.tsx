import { episodeTags } from "../lib/day"
import type { Episode } from "../server/day"
import { Badge } from "../ui"
import { Highlight } from "./record"

function EpisodeTags(props: Pick<Episode, "project" | "apps"> & { terms?: string[] }) {
  const { project, apps } = episodeTags(props)
  if (!project && !apps.length) return null
  return (
    <span className="episode-tags">
      {project && (
        <Badge tone="primary">
          <span className="sr-only">Project: </span>
          <Highlight text={project} terms={props.terms} />
        </Badge>
      )}
      {apps.map((app) => (
        <Badge key={app}>
          <span className="sr-only">App: </span>
          <Highlight text={app} terms={props.terms} />
        </Badge>
      ))}
    </span>
  )
}

export { EpisodeTags }
