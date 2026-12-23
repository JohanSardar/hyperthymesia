import Foundation
import SwiftParser
import SwiftSyntax

// Refuse standalone text actions that SwiftUI would tint like links.
// System action containers own the rendering of their buttons.
final class Actions: SyntaxVisitor {
  var failed = false
  var locations: SourceLocationConverter!
  override func visit(_ node: FunctionCallExprSyntax) -> SyntaxVisitorContinueKind {
    guard ["Button", "SwiftUI.Button"].contains(node.calledExpression.trimmedDescription),
      let first = node.arguments.first, first.label == nil
    else { return .visitChildren }
    var parent = node.parent
    while let current = parent {
      if let call = current.as(FunctionCallExprSyntax.self) {
        let name =
          call.calledExpression.as(MemberAccessExprSyntax.self)?.declName.baseName.text
          ?? call.calledExpression.trimmedDescription
        if [
          "ToolbarItem", "ToolbarItemGroup", "Menu", "confirmationDialog", "contextMenu",
          "swipeActions", "alert", "buttonStyle",
        ].contains(name) {
          return .visitChildren
        }
      }
      parent = current.parent
    }
    let loc = locations.location(for: node.positionAfterSkippingLeadingTrivia)
    print(
      "\(loc.file):\(loc.line): error: Use GhoulSwitch for settings or GhoulAction for commands. No standalone text buttons."
    )
    failed = true
    return .visitChildren
  }
}
let check = Actions(viewMode: .sourceAccurate)
for path in CommandLine.arguments.dropFirst() {
  let source = Parser.parse(source: try String(contentsOfFile: path, encoding: .utf8))
  check.locations = SourceLocationConverter(fileName: path, tree: source)
  check.walk(source)
}
exit(check.failed ? 1 : 0)
