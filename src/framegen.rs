//! FrameGen capture bridge, interpolation engine and HUD overlay.

use std::ffi::c_void;
use std::ptr;
use std::result::Result as StdResult;
use std::time::Instant;

use android_activity::AndroidApp;
use jni::errors::Result;
use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};

const REQUEST_MEDIA_PROJECTION: i32 = 0x4672;
const TYPE_APPLICATION_OVERLAY: i32 = 2038;
const FLAG_NOT_FOCUSABLE: i32 = 8;
const FLAG_NOT_TOUCHABLE: i32 = 16;
const FLAG_LAYOUT_IN_SCREEN: i32 = 256;
const VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR: i32 = 16;
const AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN: u64 = 3;
const AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureState {
    Disabled,
    OverlayPermissionRequired,
    AwaitingConsent,
    Ready,
    Error(String),
}

#[derive(Debug)]
struct Frame {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

#[derive(Debug, Default)]
struct FrameRingBuffer {
    prev_frame: Option<Frame>,
    curr_frame: Option<Frame>,
}

impl FrameRingBuffer {
    fn push(&mut self, frame: Frame) {
        let dimensions_match = self
            .curr_frame
            .as_ref()
            .is_some_and(|curr| curr.width == frame.width && curr.height == frame.height);
        if !dimensions_match {
            self.prev_frame = None;
        } else {
            self.prev_frame = self.curr_frame.take();
        }
        self.curr_frame = Some(frame);
    }

    fn frames(&self) -> Option<(&Frame, &Frame)> {
        Some((self.prev_frame.as_ref()?, self.curr_frame.as_ref()?))
    }
}

#[derive(Debug, Default)]
struct FrameInterpolationEngine {
    ring: FrameRingBuffer,
}

impl FrameInterpolationEngine {
    fn push(
        &mut self,
        frame: Frame,
        multiplier: u8,
        sharpness: f32,
        motion_threshold: f32,
    ) -> Vec<Frame> {
        self.ring.push(frame);
        let Some((prev, curr)) = self.ring.frames() else {
            return Vec::new();
        };

        let mut generated = Vec::with_capacity(multiplier.saturating_sub(1) as usize);
        for step in 1..multiplier {
            let t = step as f32 / multiplier as f32;
            generated.push(interpolate(
                prev,
                curr,
                t,
                sharpness,
                motion_threshold,
            ));
        }
        generated
    }
}

fn interpolate(
    prev: &Frame,
    curr: &Frame,
    t: f32,
    sharpness: f32,
    motion_threshold: f32,
) -> Frame {
    let width = prev.width;
    let height = prev.height;
    let mut pixels = vec![0; prev.pixels.len()];

    for y in 0..height {
        for x in 0..width {
            let pixel = (y * width + x) * 4;
            let motion = (0..3)
                .map(|channel| {
                    prev.pixels[pixel + channel].abs_diff(curr.pixels[pixel + channel])
                })
                .max()
                .unwrap_or(0) as f32;

            let motion_weight = if motion_threshold >= 255.0 || motion <= motion_threshold {
                0.0
            } else {
                (motion - motion_threshold) / (255.0 - motion_threshold)
            };
            let nearest = if t < 0.5 { 0.0 } else { 1.0 };
            let alpha = t * (1.0 - motion_weight) + nearest * motion_weight;

            for channel in 0..3 {
                let a = prev.pixels[pixel + channel] as f32;
                let b = curr.pixels[pixel + channel] as f32;
                pixels[pixel + channel] = (a + (b - a) * alpha).round().clamp(0.0, 255.0) as u8;
            }
            pixels[pixel + 3] = 255;
        }
    }

    if sharpness > 0.0 {
        apply_sharpen(&mut pixels, width, height, sharpness);
    }

    Frame {
        width,
        height,
        pixels,
    }
}

fn apply_sharpen(pixels: &mut [u8], width: usize, height: usize, sharpness: f32) {
    let source = pixels.to_vec();
    for y in 0..height {
        for x in 0..width {
            let pixel = (y * width + x) * 4;
            let mut neighbors = 0_u32;
            let mut count = 0_u32;
            for (nx, ny) in [
                (x.wrapping_sub(1), y),
                (x + 1, y),
                (x, y.wrapping_sub(1)),
                (x, y + 1),
            ] {
                if nx < width && ny < height {
                    let neighbor = (ny * width + nx) * 4;
                    for channel in 0..3 {
                        neighbors += source[neighbor + channel] as u32;
                    }
                    count += 3;
                }
            }

            if count == 0 {
                continue;
            }
            let average = neighbors as f32 / count as f32;
            for channel in 0..3 {
                let value = source[pixel + channel] as f32;
                let sharpened = value + (value - average) * sharpness * 0.65;
                pixels[pixel + channel] = sharpened.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

struct CaptureObjects {
    media_projection: GlobalRef,
    image_reader: GlobalRef,
    virtual_display: GlobalRef,
}

struct OverlayObjects {
    text_view: GlobalRef,
    window_manager: GlobalRef,
}

pub struct FrameGen {
    enabled: bool,
    multiplier: u8,
    sharpness: f32,
    motion_threshold: f32,
    engine: FrameInterpolationEngine,
    capture_state: CaptureState,
    capture_objects: Option<CaptureObjects>,
    overlay_objects: Option<OverlayObjects>,
    last_generated: Vec<Frame>,
    base_fps: f64,
    generated_fps: f64,
    latency_ms: f64,
    last_frame_time: Option<Instant>,
}

impl FrameGen {
    pub fn new() -> Self {
        Self {
            enabled: false,
            multiplier: 2,
            sharpness: 0.5,
            motion_threshold: 24.0,
            engine: FrameInterpolationEngine::default(),
            capture_state: CaptureState::Disabled,
            capture_objects: None,
            overlay_objects: None,
            last_generated: Vec::new(),
            base_fps: 0.0,
            generated_fps: 0.0,
            latency_ms: 0.0,
            last_frame_time: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
    }

    pub fn set_enabled(&mut self, app: &AndroidApp, enabled: bool) {
        if enabled == self.enabled {
            return;
        }
        self.enabled = enabled;
        if enabled {
            self.request_capture(app);
        } else {
            self.capture_state = CaptureState::Disabled;
            self.release_capture(app);
            self.hide_overlay(app);
        }
    }

    pub fn multiplier(&self) -> f32 {
        self.multiplier as f32
    }

    pub fn set_multiplier(&mut self, val: f32) {
        self.multiplier = if val >= 3.0 { 3 } else { 2 };
    }

    pub fn sharpness(&self) -> f32 {
        self.sharpness
    }

    pub fn set_sharpness(&mut self, val: f32) {
        self.sharpness = val.clamp(0.0, 1.0);
    }

    pub fn set_smooth(&mut self, val: f32) {
        self.set_sharpness(val);
    }

    pub fn motion_threshold(&self) -> f32 {
        self.motion_threshold
    }

    pub fn set_motion_threshold(&mut self, val: f32) {
        self.motion_threshold = val.clamp(0.0, 255.0);
    }

    pub fn capture_state(&self) -> &CaptureState {
        &self.capture_state
    }

    pub fn status(&self) -> String {
        match &self.capture_state {
            CaptureState::Disabled => "Tắt".into(),
            CaptureState::OverlayPermissionRequired => "Cần quyền cửa sổ nổi".into(),
            CaptureState::AwaitingConsent => "Đợi xác nhận ghi màn hình".into(),
            CaptureState::Ready => "Đang chạy".into(),
            CaptureState::Error(message) => format!("Lỗi: {message}"),
        }
    }

    pub fn hud_text(&self) -> String {
        format!(
            "{:.0} FPS -> {:.0} FPS\n{:.1} ms",
            self.base_fps, self.generated_fps, self.latency_ms
        )
    }

    pub fn base_fps(&self) -> f64 {
        self.base_fps
    }

    pub fn generated_fps(&self) -> f64 {
        self.generated_fps
    }

    pub fn latency_ms(&self) -> f64 {
        self.latency_ms
    }

    pub fn generated_frame_count(&self) -> usize {
        self.last_generated.len()
    }

    pub fn last_fps(&self) -> f64 {
        self.generated_fps
    }

    fn request_capture(&mut self, app: &AndroidApp) {
        let state = with_env(app, |env, activity| {
            if !can_draw_overlays(env, activity)? {
                request_overlay_permission(env, activity)?;
                return Ok(CaptureState::OverlayPermissionRequired);
            }
            if check_foreground_media_projection_permission(env, activity)? != 0 {
                return Ok(CaptureState::Error(
                    "Thiếu quyền FOREGROUND_SERVICE_MEDIA_PROJECTION".into(),
                ));
            }

            let manager = system_service(env, activity, "media_projection")?;
            let intent = env.call_method(
                &manager,
                "createScreenCaptureIntent",
                "()Landroid/content/Intent;",
                &[],
            )?
            .l()?;
            env.call_method(
                activity,
                "startActivityForResult",
                "(Landroid/content/Intent;I)V",
                &[
                    JValue::Object(&intent),
                    JValue::Int(REQUEST_MEDIA_PROJECTION),
                ],
            )?;
            Ok(CaptureState::AwaitingConsent)
        });

        match state {
            Ok(state) => {
                self.capture_state = state;
                if self.capture_state == CaptureState::AwaitingConsent {
                    self.show_overlay(app);
                }
            }
            Err(error) => {
                self.capture_state = CaptureState::Error(error.to_string());
                log::warn!("Không xin được quyền FrameGen: {error}");
            }
        }
    }

    pub fn on_capture_result(
        &mut self,
        app: &AndroidApp,
        result_code: i32,
        intent: &JObject,
    ) {
        if result_code != -1 {
            self.capture_state = CaptureState::Error("Người dùng từ chối ghi màn hình".into());
            return;
        }
        if intent.is_null() {
            self.capture_state = CaptureState::Error("Intent ghi màn hình bị thiếu".into());
            return;
        }

        self.release_capture(app);
        let objects = with_env_string(app, |env, activity| {
            create_capture_objects(env, activity, intent)
        });
        match objects {
            Ok(objects) => {
                self.capture_objects = Some(objects);
                self.capture_state = CaptureState::Ready;
                self.show_overlay(app);
            }
            Err(error) => {
                self.capture_state = CaptureState::Error(error.to_string());
                log::warn!("Không khởi tạo được FrameGen: {error}");
            }
        }
    }

    /// Nhận kết quả `Activity.onActivityResult` của yêu cầu MediaProjection và truyền vào
    /// `on_capture_result`. Toàn bộ luồng xử lý ở Rust qua android-activity + jni, không cần
    /// file Java/Kotlin bổ sung bên ngoài.
    pub fn on_activity_result(
        &mut self,
        app: &AndroidApp,
        request_code: i32,
        result_code: i32,
        intent: Option<&JObject>,
    ) {
        if request_code != REQUEST_MEDIA_PROJECTION {
            return;
        }

        // -1 = RESULT_OK: người dùng cho phép ghi màn hình.
        if result_code == -1 {
            let null_intent = JObject::null();
            let intent = intent.unwrap_or(&null_intent);
            self.on_capture_result(app, result_code, intent);
            return;
        }

        // Các mã khác (hủy / từ chối): báo lỗi và dừng capture.
        self.capture_state = CaptureState::Error(format!(
            "Người dùng từ chối ghi màn hình (result={result_code})"
        ));
        log::warn!("Không nhận được quyền MediaProjection (result={result_code})");
    }

    pub fn poll_capture(&mut self, app: &AndroidApp) {
        if !self.enabled || self.capture_state != CaptureState::Ready {
            return;
        }
        let reader = self
            .capture_objects
            .as_ref()
            .map(|objects| objects.image_reader.clone());
        let Some(reader) = reader else {
            return;
        };

        let frame = with_env_string(app, |env, _activity| {
            let image = env
                .call_method(
                    reader.as_obj(),
                    "acquireLatestImage",
                    "()Landroid/media/Image;",
                    &[],
                )
                .map_err(|e| e.to_string())?
                .l()
                .map_err(|e| e.to_string())?;
            if image.is_null() {
                return Ok(None);
            }

            let hardware = env
                .call_method(
                    &image,
                    "getHardwareBuffer",
                    "()Landroid/hardware/HardwareBuffer;",
                    &[],
                )
                .map_err(|e| e.to_string())?
                .l()
                .map_err(|e| e.to_string())?;
            if hardware.is_null() {
                env.call_method(&image, "close", "()V", &[])
                    .map_err(|e| e.to_string())?;
                return Ok(None);
            }

            let frame = read_hardware_buffer(env, &hardware);
            env.call_method(&hardware, "close", "()V", &[])
                .map_err(|e| e.to_string())?;
            env.call_method(&image, "close", "()V", &[])
                .map_err(|e| e.to_string())?;
            frame.map(Some)
        });

        match frame {
            Ok(Some(frame)) => {
                self.push_frame(frame);
                self.update_overlay(app);
            }
            Ok(None) => {}
            Err(error) => {
                self.capture_state = CaptureState::Error(error.to_string());
                log::warn!("Không đọc được khung hình FrameGen: {error}");
            }
        }
    }

    /// Receives a compact RGBA8888 frame from a native capture callback.
    pub unsafe fn on_frame_buffer(&mut self, ptr: *const u8, width: i32, height: i32) {
        self.on_frame_buffer_with_stride(ptr, width, height, width);
    }

    /// Receives a row-strided RGBA8888 buffer, as returned by AHardwareBuffer.
    pub unsafe fn on_frame_buffer_with_stride(
        &mut self,
        ptr: *const u8,
        width: i32,
        height: i32,
        stride: i32,
    ) {
        if ptr.is_null() || width <= 0 || height <= 0 || stride < width {
            return;
        }
        let width = width as usize;
        let height = height as usize;
        let stride = stride as usize;
        let Some(pixels_len) = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return;
        };
        let Some(source_len) = stride
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return;
        };
        let source = std::slice::from_raw_parts(ptr, source_len);
        let mut pixels = Vec::with_capacity(pixels_len);
        for row in 0..height {
            let start = row * stride * 4;
            pixels.extend_from_slice(&source[start..start + width * 4]);
        }
        self.push_frame(Frame {
            width,
            height,
            pixels,
        });
    }

    fn push_frame(&mut self, frame: Frame) {
        let started = Instant::now();
        let generated = self.engine.push(
            frame,
            self.multiplier,
            self.sharpness,
            self.motion_threshold,
        );
        self.latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        if generated.is_empty() {
            return;
        }
        self.last_generated = generated;

        let now = Instant::now();
        if let Some(previous) = self.last_frame_time.replace(now) {
            let dt = now.duration_since(previous).as_secs_f64();
            if dt > 0.0 {
                let fps = 1.0 / dt;
                self.base_fps = if self.base_fps == 0.0 {
                    fps
                } else {
                    self.base_fps * 0.8 + fps * 0.2
                };
            }
        } else {
            self.last_frame_time = Some(now);
        }
        self.generated_fps = self.base_fps * self.multiplier as f64;
    }

    fn show_overlay(&mut self, app: &AndroidApp) {
        if self.overlay_objects.is_some() {
            return;
        }
        match with_env(app, create_overlay) {
            Ok(objects) => self.overlay_objects = Some(objects),
            Err(error) => {
                self.capture_state = CaptureState::Error(error.to_string());
                log::warn!("Không tạo được HUD FrameGen: {error}");
            }
        }
    }

    fn update_overlay(&self, app: &AndroidApp) {
        let Some(objects) = self.overlay_objects.as_ref() else {
            return;
        };
        let text_view = objects.text_view.clone();
        let text = self.hud_text();
        let result = with_env(app, |env, _activity| {
            let text = env.new_string(text)?;
            env.call_method(
                text_view.as_obj(),
                "setText",
                "(Ljava/lang/CharSequence;)V",
                &[JValue::Object(&text)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::warn!("Không cập nhật được HUD FrameGen: {error}");
        }
    }

    fn hide_overlay(&mut self, app: &AndroidApp) {
        let Some(objects) = self.overlay_objects.take() else {
            return;
        };
        let window_manager = objects.window_manager.clone();
        let text_view = objects.text_view.clone();
        let result = with_env(app, |env, _activity| {
            env.call_method(
                window_manager.as_obj(),
                "removeView",
                "(Landroid/view/View;)V",
                &[JValue::Object(text_view.as_obj())],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::warn!("Không xóa được HUD FrameGen: {error}");
        }
    }

    fn release_capture(&mut self, app: &AndroidApp) {
        let Some(objects) = self.capture_objects.take() else {
            return;
        };
        let projection = objects.media_projection.clone();
        let reader = objects.image_reader.clone();
        let display = objects.virtual_display.clone();
        let result = with_env(app, |env, _activity| {
            env.call_method(display.as_obj(), "release", "()V", &[])?;
            env.call_method(reader.as_obj(), "close", "()V", &[])?;
            env.call_method(projection.as_obj(), "stop", "()V", &[])?;
            Ok(())
        });
        if let Err(error) = result {
            log::warn!("Không giải phóng được capture FrameGen: {error}");
        }
    }
}

fn with_env<T>(
    app: &AndroidApp,
    f: impl FnOnce(&mut JNIEnv, &JObject) -> Result<T>,
) -> Result<T> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast())? };
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut env = vm.attach_current_thread_permanently()?;
    let result = env.with_local_frame(32, |env| f(env, &activity));
    if env.exception_check()? {
        env.exception_clear()?;
    }
    result
}

fn with_env_string<T>(
    app: &AndroidApp,
    f: impl FnOnce(&mut JNIEnv, &JObject) -> StdResult<T, String>,
) -> StdResult<T, String> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
        .map_err(|e| e.to_string())?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut env = vm
        .attach_current_thread_permanently()
        .map_err(|e| e.to_string())?;
    let result = f(&mut env, &activity);
    if env.exception_check().map_err(|e| e.to_string())? {
        env.exception_clear().map_err(|e| e.to_string())?;
    }
    result
}

fn system_service<'a>(env: &mut JNIEnv<'a>, activity: &JObject, name: &str) -> Result<JObject<'a>> {
    let name = env.new_string(name)?;
    env.call_method(
        activity,
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(&name)],
    )?
    .l()
}

fn can_draw_overlays(env: &mut JNIEnv, activity: &JObject) -> Result<bool> {
    env.call_static_method(
        "android/provider/Settings",
        "canDrawOverlays",
        "(Landroid/content/Context;)Z",
        &[JValue::Object(activity)],
    )?
    .z()
}

fn request_overlay_permission(env: &mut JNIEnv, activity: &JObject) -> Result<()> {
    let package = env
        .call_method(
            activity,
            "getPackageName",
            "()Ljava/lang/String;",
            &[],
        )?
        .l()?;
    let package = env
        .get_string(&JString::from(package))?
        .to_string_lossy()
        .into_owned();
    let uri_text = env.new_string(format!("package:{package}"))?;
    let uri = env.call_static_method(
        "android/net/Uri",
        "parse",
        "(Ljava/lang/String;)Landroid/net/Uri;",
        &[JValue::Object(&uri_text)],
    )?
    .l()?;
    let action = env.new_string("android.settings.action.MANAGE_OVERLAY_PERMISSION")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;Landroid/net/Uri;)V",
        &[JValue::Object(&action), JValue::Object(&uri)],
    )?;
    env.call_method(
        activity,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[JValue::Object(&intent)],
    )?;
    Ok(())
}

fn check_foreground_media_projection_permission(
    env: &mut JNIEnv,
    activity: &JObject,
) -> Result<i32> {
    let permission = env.new_string("android.permission.FOREGROUND_SERVICE_MEDIA_PROJECTION")?;
    env.call_method(
        activity,
        "checkSelfPermission",
        "(Ljava/lang/String;)I",
        &[JValue::Object(&permission)],
    )?
    .i()
}

fn create_capture_objects(
    env: &mut JNIEnv,
    activity: &JObject,
    intent: &JObject,
) -> StdResult<CaptureObjects, String> {
    let manager = system_service(env, activity, "media_projection")
        .map_err(|e| e.to_string())?;
    let projection = env.call_method(
        &manager,
        "getMediaProjection",
        "(ILandroid/content/Intent;)Landroid/media/projection/MediaProjection;",
        &[JValue::Int(-1), JValue::Object(intent)],
    )
    .map_err(|e| e.to_string())?
    .l()
    .map_err(|e| e.to_string())?;
    if projection.is_null() {
        return Err("MediaProjection không được tạo".into());
    }

    let resources = env
        .call_method(
            activity,
            "getResources",
            "()Landroid/content/res/Resources;",
            &[],
        )
        .map_err(|e| e.to_string())?
        .l()
        .map_err(|e| e.to_string())?;
    let metrics = env
        .call_method(
            &resources,
            "getDisplayMetrics",
            "()Landroid/util/DisplayMetrics;",
            &[],
        )
        .map_err(|e| e.to_string())?
        .l()
        .map_err(|e| e.to_string())?;
    let width = env
        .get_field(&metrics, "widthPixels", "I")
        .map_err(|e| e.to_string())?
        .i()
        .map_err(|e| e.to_string())?;
    let height = env
        .get_field(&metrics, "heightPixels", "I")
        .map_err(|e| e.to_string())?
        .i()
        .map_err(|e| e.to_string())?;
    let density = env
        .get_field(&metrics, "densityDpi", "I")
        .map_err(|e| e.to_string())?
        .i()
        .map_err(|e| e.to_string())?;

    let reader = env.call_static_method(
        "android/media/ImageReader",
        "newInstance",
        "(IIII)Landroid/media/ImageReader;",
        &[
            JValue::Int(width),
            JValue::Int(height),
            JValue::Int(AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM as i32),
            JValue::Int(2),
        ],
    )
    .map_err(|e| e.to_string())?
    .l()
    .map_err(|e| e.to_string())?;
    let surface = env
        .call_method(
            &reader,
            "getSurface",
            "()Landroid/view/Surface;",
            &[],
        )
        .map_err(|e| e.to_string())?
        .l()
        .map_err(|e| e.to_string())?;
    let name = env.new_string("FrameGen").map_err(|e| e.to_string())?;
    let null = JObject::null();
    let display = env.call_method(
        &projection,
        "createVirtualDisplay",
        "(Ljava/lang/String;IIILandroid/view/Surface;Landroid/hardware/display/VirtualDisplay$Callback;Landroid/os/Handler;)Landroid/hardware/display/VirtualDisplay;",
        &[
            JValue::Object(&name),
            JValue::Int(width),
            JValue::Int(height),
            JValue::Int(density),
            JValue::Int(VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR),
            JValue::Object(&surface),
            JValue::Object(&null),
            JValue::Object(&null),
        ],
    )
    .map_err(|e| e.to_string())?
    .l()
    .map_err(|e| e.to_string())?;
    if display.is_null() {
        return Err("VirtualDisplay không được tạo".into());
    }

    Ok(CaptureObjects {
        media_projection: env
            .new_global_ref(projection)
            .map_err(|e| e.to_string())?,
        image_reader: env
            .new_global_ref(reader)
            .map_err(|e| e.to_string())?,
        virtual_display: env
            .new_global_ref(display)
            .map_err(|e| e.to_string())?,
    })
}

fn read_hardware_buffer(
    env: &mut JNIEnv,
    hardware: &JObject,
) -> StdResult<Frame, String> {
    let buffer = unsafe {
        ndk_sys::AHardwareBuffer_fromHardwareBuffer(
            env.get_native_interface(),
            hardware.as_raw(),
        )
    };
    if buffer.is_null() {
        return Err("AHardwareBuffer không hợp lệ".into());
    }

    unsafe { ndk_sys::AHardwareBuffer_acquire(buffer) };
    let mut desc: ndk_sys::AHardwareBuffer_Desc = unsafe { std::mem::zeroed() };
    unsafe { ndk_sys::AHardwareBuffer_describe(buffer, &mut desc) };
    if desc.format != AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM
        || desc.width == 0
        || desc.height == 0
        || desc.stride < desc.width
    {
        unsafe { ndk_sys::AHardwareBuffer_release(buffer) };
        return Err("Định dạng AHardwareBuffer không hỗ trợ".into());
    }

    let mut address: *mut c_void = ptr::null_mut();
    let lock_result = unsafe {
        ndk_sys::AHardwareBuffer_lock(
            buffer,
            AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN,
            -1,
            ptr::null(),
            &mut address,
        )
    };
    if lock_result != 0 || address.is_null() {
        unsafe { ndk_sys::AHardwareBuffer_release(buffer) };
        return Err(format!("Không lock AHardwareBuffer ({lock_result})"));
    }

    let frame = unsafe {
        copy_hardware_buffer(
            address.cast(),
            desc.width as i32,
            desc.height as i32,
            desc.stride as i32,
        )
    };
    let unlock_result =
        unsafe { ndk_sys::AHardwareBuffer_unlock(buffer, ptr::null_mut()) };
    unsafe { ndk_sys::AHardwareBuffer_release(buffer) };
    if unlock_result != 0 {
        return Err(format!(
            "Không unlock AHardwareBuffer ({unlock_result})"
        ));
    }
    frame.ok_or_else(|| "Không copy AHardwareBuffer".into())
}

unsafe fn copy_hardware_buffer(
    ptr: *const u8,
    width: i32,
    height: i32,
    stride: i32,
) -> Option<Frame> {
    if ptr.is_null() || width <= 0 || height <= 0 || stride < width {
        return None;
    }
    let width = width as usize;
    let height = height as usize;
    let stride = stride as usize;
    let source_len = stride.checked_mul(height)?.checked_mul(4)?;
    let source = std::slice::from_raw_parts(ptr, source_len);
    let mut pixels = Vec::with_capacity(width.checked_mul(height)?.checked_mul(4)?);
    for row in 0..height {
        let start = row.checked_mul(stride)?.checked_mul(4)?;
        let end = start.checked_add(width.checked_mul(4)?)?;
        pixels.extend_from_slice(source.get(start..end)?);
    }
    Some(Frame {
        width,
        height,
        pixels,
    })
}

fn create_overlay(env: &mut JNIEnv, activity: &JObject) -> Result<OverlayObjects> {
    let manager = system_service(env, activity, "window")?;
    let text_view = env.new_object(
        "android/widget/TextView",
        "(Landroid/content/Context;)V",
        &[JValue::Object(activity)],
    )?;
    let text = env.new_string("FrameGen")?;
    env.call_method(
        &text_view,
        "setText",
        "(Ljava/lang/CharSequence;)V",
        &[JValue::Object(&text)],
    )?;
    env.call_method(
        &text_view,
        "setTextColor",
        "(I)V",
        &[JValue::Int(0xFF00_FFB3_u32 as i32)],
    )?;
    env.call_method(
        &text_view,
        "setTextSize",
        "(F)V",
        &[JValue::Float(13.0)],
    )?;
    env.call_method(
        &text_view,
        "setBackgroundColor",
        "(I)V",
        &[JValue::Int(0xCC00_0000_u32 as i32)],
    )?;
    env.call_method(
        &text_view,
        "setPadding",
        "(IIII)V",
        &[
            JValue::Int(12),
            JValue::Int(8),
            JValue::Int(12),
            JValue::Int(8),
        ],
    )?;

    let params = env.new_object(
        "android/view/WindowManager$LayoutParams",
        "(IIIII)V",
        &[
            JValue::Int(-2),
            JValue::Int(-2),
            JValue::Int(TYPE_APPLICATION_OVERLAY),
            JValue::Int(FLAG_NOT_FOCUSABLE | FLAG_NOT_TOUCHABLE | FLAG_LAYOUT_IN_SCREEN),
            JValue::Int(-3),
        ],
    )?;
    env.set_field(&params, "gravity", "I", JValue::Int(53))?;
    env.set_field(&params, "x", "I", JValue::Int(24))?;
    env.set_field(&params, "y", "I", JValue::Int(80))?;
    env.call_method(
        &manager,
        "addView",
        "(Landroid/view/View;Landroid/view/ViewGroup$LayoutParams;)V",
        &[JValue::Object(&text_view), JValue::Object(&params)],
    )?;

    Ok(OverlayObjects {
        text_view: env.new_global_ref(text_view)?,
        window_manager: env.new_global_ref(manager)?,
    })
}
