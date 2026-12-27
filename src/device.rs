//! Đọc thông số qua API Android (JNI).
//! Ứng dụng thường không được đọc /sys/class/power_supply trên nhiều máy, nên phải dùng API.

use android_activity::AndroidApp;
use jni::errors::Result;
use jni::objects::{JObject, JValue};
use jni::{JNIEnv, JavaVM};

use crate::model::{battery_percent, Stats};

/// Chạy một đoạn JNI với `Activity`, tự giải phóng tham chiếu và xóa exception nếu lỗi.
fn with_env<T>(app: &AndroidApp, f: impl FnOnce(&mut JNIEnv, &JObject) -> Result<T>) -> Result<T> {
    // SAFETY: hai con trỏ do android-activity cung cấp, còn hiệu lực khi app đang chạy.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast())? };
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut env = vm.attach_current_thread_permanently()?;
    let result = env.with_local_frame(32, |env| f(env, &activity));
    if env.exception_check()? {
        env.exception_clear()?;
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

fn int_extra(env: &mut JNIEnv, intent: &JObject, key: &str) -> Result<i32> {
    let key = env.new_string(key)?;
    env.call_method(
        intent,
        "getIntExtra",
        "(Ljava/lang/String;I)I",
        &[JValue::Object(&key), JValue::Int(-1)],
    )?
    .i()
}

fn read_battery(env: &mut JNIEnv, activity: &JObject, s: &mut Stats) -> Result<()> {
    let action = env.new_string("android.intent.action.BATTERY_CHANGED")?;
    let filter = env.new_object(
        "android/content/IntentFilter",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&action)],
    )?;
    // receiver = null: chỉ lấy trạng thái pin mới nhất, không đăng ký lắng nghe.
    let null = JObject::null();
    let intent = env
        .call_method(
            activity,
            "registerReceiver",
            "(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;)Landroid/content/Intent;",
            &[JValue::Object(&null), JValue::Object(&filter)],
        )?
        .l()?;
    if intent.is_null() {
        return Ok(());
    }

    let level = int_extra(env, &intent, "level")?;
    let scale = int_extra(env, &intent, "scale")?;
    s.battery_percent = battery_percent(level, scale);

    let temp = int_extra(env, &intent, "temperature")?; // đơn vị 0.1 °C
    s.battery_temp_c = (temp > 0).then(|| temp as f32 / 10.0);

    let status = int_extra(env, &intent, "status")?;
    s.charging = status == 2 || status == 5; // đang sạc hoặc đã đầy
    Ok(())
}

fn read_memory(env: &mut JNIEnv, activity: &JObject, s: &mut Stats) -> Result<()> {
    let manager = system_service(env, activity, "activity")?;
    let info = env.new_object("android/app/ActivityManager$MemoryInfo", "()V", &[])?;
    env.call_method(
        &manager,
        "getMemoryInfo",
        "(Landroid/app/ActivityManager$MemoryInfo;)V",
        &[JValue::Object(&info)],
    )?;
    s.ram_total = env.get_field(&info, "totalMem", "J")?.j()?.max(0) as u64;
    s.ram_available = env.get_field(&info, "availMem", "J")?.j()?.max(0) as u64;
    s.low_memory = env.get_field(&info, "lowMemory", "Z")?.z()?;
    Ok(())
}

fn read_power(env: &mut JNIEnv, activity: &JObject, s: &mut Stats) -> Result<()> {
    let power = system_service(env, activity, "power")?;
    s.power_save = env
        .call_method(&power, "isPowerSaveMode", "()Z", &[])?
        .z()?;
    if AndroidApp::sdk_version() >= 29 {
        s.thermal_status = Some(
            env.call_method(&power, "getCurrentThermalStatus", "()I", &[])?
                .i()?,
        );
    }
    Ok(())
}

fn read_display(env: &mut JNIEnv, activity: &JObject, s: &mut Stats) -> Result<()> {
    let manager = env
        .call_method(
            activity,
            "getWindowManager",
            "()Landroid/view/WindowManager;",
            &[],
        )?
        .l()?;
    let display = env
        .call_method(
            &manager,
            "getDefaultDisplay",
            "()Landroid/view/Display;",
            &[],
        )?
        .l()?;
    let hz = env
        .call_method(&display, "getRefreshRate", "()F", &[])?
        .f()?;
    s.refresh_rate = Some(hz);
    Ok(())
}

/// Đọc từng nhóm riêng: một nhóm lỗi không làm mất các nhóm còn lại.
pub fn read_stats(app: &AndroidApp) -> Stats {
    let mut s = Stats::default();
    for (name, reader) in [
        (
            "pin",
            read_battery as fn(&mut JNIEnv, &JObject, &mut Stats) -> Result<()>,
        ),
        ("ram", read_memory),
        ("nguồn", read_power),
        ("màn hình", read_display),
    ] {
        if let Err(e) = with_env(app, |env, activity| reader(env, activity, &mut s)) {
            log::warn!("Không đọc được {name}: {e}");
        }
    }
    s
}

/// Mở một trang trong Cài đặt của Android.
pub fn open_settings(app: &AndroidApp, action: &str) {
    let result = with_env(app, |env, activity| {
        let action = env.new_string(action)?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&action)],
        )?;
        env.call_method(
            activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    });
    if let Err(e) = result {
        log::warn!("Không mở được cài đặt: {e}");
    }
}

/// Mở một URL trong trình duyệt mặc định của thiết bị (dùng cho nút Support Dev).
pub fn open_url(app: &AndroidApp, url: &str) {
    let result = with_env(app, |env, activity| {
        let url_str = env.new_string(url)?;
        let uri = env.call_static_method(
            "android/net/Uri",
            "parse",
            "(Ljava/lang/String;)Landroid/net/Uri;",
            &[JValue::Object(&url_str)],
        )?
        .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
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
    });
    if let Err(e) = result {
        log::warn!("Không mở được đường dẫn: {e}");
    }
}
