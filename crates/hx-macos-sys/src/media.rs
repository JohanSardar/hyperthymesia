use super::*;
use dispatch2::DispatchQueue;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFDictionary, CFMutableData};
use objc2_core_image::{CIContext, CIImage};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSObject};
use objc2_image_io::CGImageDestination;
use objc2_screen_capture_kit::*;

/// SCK owns immutable IOSurface-backed samples. Retaining a sample extends its
/// lifetime across queues; consumers never mutate the shared pixel buffer.
pub struct Frame {
    sample: CFRetained<CMSampleBuffer>,
    pub nanos: u64,
}
unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}
struct OutputState {
    frames: ArrayQueue<Frame>,
    dropped: AtomicU64,
    failure: Mutex<Option<String>>,
}
define_class!(
    #[unsafe(super=NSObject)]
    #[ivars=Arc<OutputState>]
    struct Output;
    unsafe impl NSObjectProtocol for Output {}
    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stopped(&self, _stream: &SCStream, error: &NSError) {
            *self.ivars().failure.lock().expect("stream failure") = Some(error.to_string());
        }
    }
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn output(&self,_stream:&SCStream,sample:&CMSampleBuffer,kind:SCStreamOutputType) {
            if kind!=SCStreamOutputType::Screen {return;}
            if unsafe {sample.image_buffer()}.is_none() {return;}
            // SCK emits status-only/idle samples; these are not new visual evidence.
            let complete=unsafe {sample.sample_attachments_array(false)}.and_then(|array| {
                let array=unsafe {CFRetained::cast_unchecked::<CFArray<CFType>>(array)};
                let dictionary=array.get(0)?.downcast::<CFDictionary>().ok()?;
                let dictionary=unsafe {CFRetained::cast_unchecked::<CFDictionary<CFString,CFType>>(dictionary)};
                let key=unsafe {&*(SCStreamFrameInfoStatus as *const NSString).cast::<CFString>()};
                let value=dictionary.get(key)?;
                let number=value.downcast::<objc2_core_foundation::CFNumber>().ok()?;
                let number=unsafe {&*((&*number as *const objc2_core_foundation::CFNumber).cast::<NSNumber>())};
                Some(number.integerValue()==SCFrameStatus::Complete.0)
            }).unwrap_or(false);
            if !complete {return;}
            let sample=unsafe {CFRetained::retain(NonNull::from(sample))};
            if self.ivars().frames.force_push(Frame {sample,nanos:continuous_nanos()}).is_some(){self.ivars().dropped.fetch_add(1,Ordering::Relaxed);}
        }
    }
);
/// `ScreenStream::start` errors that mean there is no window to capture, as
/// opposed to capture itself failing.
pub const NO_WINDOW_BOUNDS: &str = "focused window bounds unavailable";
pub const NO_MATCHING_WINDOW: &str = "no matching focused window";
/// AX was busy or focus moved during setup. Retry from the next observation.
pub const WINDOW_IN_TRANSITION: &str = "focused window changing or busy";
/// The windows on screen, front to back. ScreenCaptureKit's own list has no
/// such order.
fn window_order() -> Vec<CGWindowID> {
    let Some(ids) = CGWindowListCreate(CGWindowListOption::OptionOnScreenOnly, 0) else {
        return vec![];
    };
    // The array holds plain window numbers, not objects.
    (0..ids.count())
        .map(|i| unsafe { ids.value_at_index(i) } as usize as CGWindowID)
        .collect()
}
/// AX and ScreenCaptureKit share a WindowServer ID. The AX lookup is not
/// public SDK API, so resolve it at runtime and keep the geometry fallback.
fn window_id(window: &AXUIElement) -> Option<CGWindowID> {
    type GetWindow = unsafe extern "C" fn(*const AXUIElement, *mut CGWindowID) -> i32;
    // The symbol, when available, takes a live AX element and an out parameter.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"_AXUIElementGetWindow".as_ptr()) };
    if symbol.is_null() {
        return None;
    }
    let get_window = unsafe { std::mem::transmute::<*mut libc::c_void, GetWindow>(symbol) };
    let mut id = 0;
    (unsafe { get_window(window, &mut id) } == 0 && id != 0).then_some(id)
}
pub struct ScreenStream {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    state: Arc<OutputState>,
    /// The window that had the focus when the stream was started on it.
    window: CFRetained<AXUIElement>,
    pub width: u32,
    pub height: u32,
}
fn wait_completion(
    call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let block = RcBlock::new(move |err: *mut NSError| {
        let result = if err.is_null() {
            Ok(())
        } else {
            Err(unsafe { &*err }.to_string())
        };
        let _ = tx.try_send(result);
    });
    call(&block);
    rx.recv_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?
}
impl ScreenStream {
    /// Capture a fixed foreground window on the main display. Inclusion filtering
    /// prevents another app appearing in the recording during activation races.
    pub fn start(focus: &Focus) -> Result<Self, String> {
        if !permissions().screen {
            return Err("PermissionDenied".into());
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let pid = focus.pid;
        let title = focus.title.clone();
        enable_accessibility(focus);
        let focused = read_focused_window(pid).map_err(|error| match error {
            AXError::CannotComplete => WINDOW_IN_TRANSITION,
            _ => NO_WINDOW_BOUNDS,
        })?;
        // An exact ID needs no additional AX calls. During a switch the app
        // can be too busy to return position or size, or still be moving.
        enum Target {
            Id(CGWindowID),
            Bounds(CGRect),
        }
        let target = match window_id(&focused) {
            Some(id) => Target::Id(id),
            None => Target::Bounds(window_bounds(&focused).ok_or(NO_WINDOW_BOUNDS)?),
        };
        let block = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                let result = (|| -> Result<_, String> {
                    if content.is_null() {
                        return Err(if error.is_null() {
                            "no shareable content".into()
                        } else {
                            unsafe { &*error }.to_string()
                        });
                    }
                    unsafe {
                        let content = &*content;
                        let windows = content.windows();
                        let window = match target {
                            Target::Id(id) => windows
                                .iter()
                                .find(|w| {
                                    w.windowID() == id
                                        && w.windowLayer() == 0
                                        && w.isOnScreen()
                                        && w.owningApplication()
                                            .is_some_and(|a| a.processID() == pid)
                                })
                                .ok_or(NO_MATCHING_WINDOW)?,
                            Target::Bounds(bounds) => {
                                let front_to_back = window_order();
                                let candidates: Vec<_> = windows
                                    .iter()
                                    .map(|w| super::window_match::WindowCandidate {
                                        pid: w.owningApplication().map_or(-1, |a| a.processID()),
                                        layer: w.windowLayer() as i32,
                                        on_screen: w.isOnScreen(),
                                        bounds: w.frame(),
                                        title: w.title().map(|t| t.to_string()),
                                        depth: front_to_back
                                            .iter()
                                            .position(|id| *id == w.windowID())
                                            .unwrap_or(usize::MAX),
                                    })
                                    .collect();
                                let index = super::window_match::select_window(
                                    &candidates,
                                    pid,
                                    bounds,
                                    title.as_deref(),
                                )
                                .ok_or(NO_MATCHING_WINDOW)?;
                                windows.objectAtIndex(index)
                            }
                        };
                        let display = content
                            .displays()
                            .iter()
                            .find(|d| d.displayID() == CGMainDisplayID())
                            .ok_or("no main display")?;
                        // Only this window is included. A broader display view requires a
                        // continuously refreshed per-window privacy map.
                        let filter = SCContentFilter::initWithDisplay_includingWindows(
                            SCContentFilter::alloc(),
                            &display,
                            &NSArray::from_retained_slice(&[window]),
                        );
                        let width = display.width() as u32;
                        let height = display.height() as u32;
                        let config = SCStreamConfiguration::new();
                        config.setWidth(width as usize);
                        config.setHeight(height as usize);
                        config.setMinimumFrameInterval(CMTime {
                            value: 1,
                            timescale: 1,
                            flags: objc2_core_media::CMTimeFlags::Valid,
                            epoch: 0,
                        });
                        config.setQueueDepth(3);
                        config.setShowsCursor(false);
                        config.setCapturesAudio(false);
                        let state = Arc::new(OutputState {
                            // Consumers only need the newest frame for the next cadence tick.
                            frames: ArrayQueue::new(1),
                            dropped: AtomicU64::new(0),
                            failure: Mutex::new(None),
                        });
                        let output: Retained<Output> = {
                            let obj = Output::alloc().set_ivars(state.clone());
                            msg_send![super(obj), init]
                        };
                        let stream = SCStream::initWithFilter_configuration_delegate(
                            SCStream::alloc(),
                            &filter,
                            &config,
                            Some(ProtocolObject::from_ref(&*output)),
                        );
                        Ok((stream, width, height, output, state))
                    }
                })();
                let _ = tx.try_send(result);
            },
        );
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true,true,&block);
        }
        let (stream, width, height, output, state) = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())??;
        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&DispatchQueue::new("com.hyperthymesia.screen", None)),
                )
                .map_err(|e| e.to_string())?;
        }
        wait_completion(|cb| unsafe { stream.startCaptureWithCompletionHandler(Some(cb)) })?;
        let capture = Self {
            stream,
            _output: output,
            state,
            window: focused,
            width,
            height,
        };
        // Focus can change while SCK enumerates windows and starts the stream.
        if !capture.has_focus(focus) {
            return Err(WINDOW_IN_TRANSITION.into());
        }
        Ok(capture)
    }
    /// Whether the window this stream shows still has its app's focus. Tells
    /// apart windows that share an app, a title (many have an empty one) and
    /// even a place on screen. An app too busy to answer counts as unchanged.
    pub fn has_focus(&self, focus: &Focus) -> bool {
        focused_window(focus.pid).is_none_or(|w| w == self.window)
    }
    pub fn pop(&self) -> Option<Frame> {
        self.state.frames.pop()
    }
    pub fn failure(&self) -> Option<String> {
        self.state.failure.lock().expect("stream failure").clone()
    }
    pub fn dropped(&self) -> u64 {
        self.state.dropped.load(Ordering::Relaxed)
    }
}
impl Drop for ScreenStream {
    fn drop(&mut self) {
        let _ =
            wait_completion(|cb| unsafe { self.stream.stopCaptureWithCompletionHandler(Some(cb)) });
    }
}
impl Frame {
    pub fn jpeg(&self) -> Result<Vec<u8>, String> {
        // This runs on a long-lived Rust capture thread without AppKit's pool.
        // Release temporary Core Image/Foundation objects after each screenshot.
        objc2::rc::autoreleasepool(|_| unsafe {
            let pixel = self.sample.image_buffer().ok_or("no pixel buffer")?;
            let image = CIImage::imageWithCVPixelBuffer(&pixel);
            let context = CIContext::contextWithOptions(None);
            let cg = context
                .createCGImage_fromRect(&image, image.extent())
                .ok_or("CGImage conversion failed")?;
            let data = CFMutableData::new(None, 0).ok_or("image buffer allocation")?;
            let destination =
                CGImageDestination::with_data(&data, &CFString::from_str("public.jpeg"), 1, None)
                    .ok_or("JPEG destination")?;
            let key = &*(objc2_image_io::kCGImageDestinationLossyCompressionQuality
                as *const CFString)
                .cast::<NSString>();
            let quality = NSNumber::new_f64(0.92);
            let options = NSDictionary::from_slices(&[key], &[&*quality]);
            let properties =
                &*((&*options as *const NSDictionary<NSString, NSNumber>).cast::<CFDictionary>());
            destination.add_image(&cg, Some(properties));
            if !destination.finalize() {
                return Err("JPEG encoding failed".into());
            }
            Ok(data.to_vec())
        })
    }
}
