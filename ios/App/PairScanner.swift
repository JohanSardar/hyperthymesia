import AVFoundation
import SwiftUI
import VisionKit

struct PairScanner: View {
    var onLink: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var ready = false
    @State private var failure: String?
    @State private var invalidCode = false
    @State private var finished = false

    var body: some View {
        NavigationStack {
            Group {
                if let failure {
                    ContentUnavailableView("Scanner unavailable", systemImage: "camera.fill",
                        description: Text("\(failure) You can also paste the pairing link in Settings."))
                } else if ready {
                    QRReader(failure: $failure) { text in
                        guard !finished else { return }
                        guard (try? PairLink(text)) != nil else {
                            invalidCode = true
                            return
                        }
                        finished = true
                        onLink(text)
                        dismiss()
                    }
                    .safeAreaInset(edge: .bottom) {
                        Text(invalidCode ? "This code isn’t a Hyperthymesia pairing link. Try another code."
                                         : "Point the camera at the pairing code on your Mac.")
                            .font(.callout).frame(maxWidth: .infinity).padding().background(.regularMaterial)
                    }
                } else {
                    ProgressView("Preparing camera")
                }
            }
            .navigationTitle("Scan Mac code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .task {
                guard DataScannerViewController.isSupported else {
                    failure = "This device doesn’t support live scanning."
                    return
                }
                guard await AVCaptureDevice.requestAccess(for: .video) else {
                    failure = "Enable camera access for Hyperthymesia in iOS Settings."
                    return
                }
                guard DataScannerViewController.isAvailable else {
                    failure = "The camera is unavailable."
                    return
                }
                ready = true
            }
        }
    }
}

private struct QRReader: UIViewControllerRepresentable {
    @Binding var failure: String?
    let read: (String) -> Void

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let reader: QRReader
        init(_ reader: QRReader) { self.reader = reader }

        func dataScanner(_ dataScanner: DataScannerViewController,
                         didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            for item in addedItems {
                if case .barcode(let code) = item, let value = code.payloadStringValue { reader.read(value) }
            }
        }

        func dataScanner(_ dataScanner: DataScannerViewController,
                         becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            reader.failure = error.localizedDescription
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let controller = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                                   isHighlightingEnabled: true)
        controller.delegate = context.coordinator
        do { try controller.startScanning() }
        catch { Task { @MainActor in failure = error.localizedDescription } }
        return controller
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ controller: DataScannerViewController, coordinator: Coordinator) {
        controller.stopScanning()
        controller.delegate = nil
    }
}
