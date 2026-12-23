import Foundation

struct MacDay: Codable {
  struct Span: Codable {
    let start, end: String
    let app_name, app_bundle_id, url, window_title: String?
    let label: String
    let evidence: [Int]
    var apps: [String] {
      let known = [
        "com.t3tools.t3code": "T3 Code", "com.google.Chrome": "Chrome", "com.apple.Notes": "Notes",
      ]
      var result = [app_bundle_id.flatMap { known[$0] } ?? app_name ?? app_bundle_id ?? label]
      if let url, let host = URL(string: url)?.host {
        let domain = host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
        result.append(["github.com": "GitHub", "x.com": "X"][domain] ?? domain)
      }
      return result
    }
  }
  struct Lane: Codable {
    let kind: String
    let spans: [Span]
  }
  struct Interval: Codable { let start, end: String }
  struct Claim: Codable {
    let actor, action, object, basis, outcome: String
    let evidence: [Int]
    let outcome_evidence: [Int]?
  }
  struct Citation: Codable, Hashable {
    let id: Int
    let revision_id: Int?
  }
  struct Episode: Codable {
    let id, title, description: String
    let intervals: [Interval]
    let claims: [Claim]
    let citations: [Citation]
    let evidence: [Int]
  }
  struct Group: Codable {
    let title: String
    let goal: String?
    let episode_ids: [String]
  }
  let episodes: [Episode]
  let tasks: [Group]
  let lanes: [Lane]
  struct Source: Codable { let kind, name: String }
  let record_sources: [String: Source]?
  struct Point: Codable {
    let kind: String
    let evidence: Int
  }
  let points: [Point]?

  func project() throws -> [(PhoneEntry, [Citation])] {
    func date(_ s: String) throws -> Date {
      if let date = try? Date(
        s, strategy: Date.ISO8601FormatStyle(includingFractionalSeconds: true))
      {
        return date
      }
      return try Date(s, strategy: .iso8601)
    }
    func unique(_ names: [String]) -> [String] {
      var seen = Set<String>()
      return names.filter { seen.insert($0).inserted }
    }
    let spans = try lanes.filter { ["focus", "browser"].contains($0.kind) }.flatMap(\.spans).map {
      (try date($0.start), try date($0.end), $0)
    }.sorted { $0.0 < $1.0 }
    let phoneIDs = Set((points ?? []).filter { $0.kind == "phone.activity" }.map(\.evidence))
    var result = [(PhoneEntry, [Citation])]()
    for episode in episodes {
      let groups = tasks.filter { $0.episode_ids.contains(episode.id) }
      for interval in episode.intervals {
        let start = try date(interval.start)
        let end = try date(interval.end)
        let visible = spans.filter { $0.0 < end && $0.1 > start }
        var refs = episode.citations
        var ids = Set(refs.map(\.id))
        func add(_ values: [Int]) {
          for id in values where ids.insert(id).inserted {
            refs.append(.init(id: id, revision_id: nil))
          }
        }
        add(episode.evidence)
        var steps = [PhoneStep]()
        for claim in episode.claims {
          let evidence = Set(claim.evidence + (claim.outcome_evidence ?? []))
          add(evidence.sorted())
          let apps = visible.filter { !evidence.isDisjoint(with: $0.2.evidence) }.flatMap {
            $0.2.apps
          }
          steps.append(
            .init(
              id: "claim-\(steps.count)",
              title: [claim.actor, claim.action, claim.object].joined(separator: " "),
              detail: [claim.basis, claim.outcome].joined(separator: " · "), start: nil, end: nil,
              apps: unique(apps)))
        }
        let sources: [Source] = refs.compactMap { ref in
          record_sources?[String(ref.id)] ?? (phoneIDs.contains(ref.id) ? Source(kind: "phone", name: "iPhone") : nil)
        }
        let area = sources.isEmpty ? "Mac" : unique(sources.map(\.name)).joined(separator: " · ")
        let phoneOnly = !sources.isEmpty && sources.allSatisfy { $0.kind == "phone" }
        let context = phoneOnly ? [] : visible
        for (from, to, span) in context {
          add(span.evidence)
          steps.append(
            .init(
              id: "span-\(steps.count)", title: span.window_title ?? span.label,
              detail: [span.app_name, span.url].compactMap { $0 }.joined(separator: " · "),
              start: max(start, from), end: min(end, to), apps: span.apps))
        }
        let entry = PhoneEntry(
          id: "mac.\(episode.id).\(interval.start)", title: episode.title,
          summary: episode.description,
          start: start, end: end, apps: unique(context.flatMap { $0.2.apps }), area: area,
          project: groups.map(\.title).joined(separator: " / "),
          goal: unique(groups.compactMap(\.goal)).joined(separator: " / "), steps: steps,
          kind: phoneOnly ? "phone" : "mac")
        result.append((entry, refs))
      }
    }
    return result
  }
}
