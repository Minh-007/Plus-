# Rust Game Monitor

Ứng dụng Android viết bằng Rust: theo dõi pin, nhiệt độ, RAM, tần số quét và gợi ý trước khi chơi game.

Tab Monitor chỉ đọc thông số hệ thống; một app thường (không root) không can thiệp được vào hiệu năng của game khác.
Tab FrameGen là module nội suy thử nghiệm, dùng MediaProjection/AHardwareBuffer và cần cấp quyền ghi màn hình.

## Cách 1: build trên GitHub (không cần cài gì)

1. Tạo repository mới và đưa toàn bộ thư mục này lên, gồm cả thư mục ẩn `.github`.
2. Mở tab **Actions**, chọn **Build APK**, chờ chạy xong.
3. Tải mục **rust-game-monitor-apk**, giải nén, chép file `.apk` vào điện thoại và cài
   (cần cho phép cài từ nguồn không xác định).

## Cách 2: build trên máy tính

Cần Rust, Android SDK và NDK (cài qua Android Studio), đặt biến `ANDROID_HOME`.

    rustup target add aarch64-linux-android
    cargo install cargo-apk2 --locked
    cargo apk2 run        # bật USB debugging và cắm điện thoại

## Cấu trúc

| File | Nội dung |
|---|---|
| `src/lib.rs` | Điểm vào `android_main` |
| `src/app.rs` | Giao diện (egui) |
| `src/device.rs` | Đọc thông số qua JNI |
| `src/framegen.rs` | Capture bridge, ring buffer, nội suy và HUD |
| `src/model.rs` | Logic và unit test |

APK mặc định là bản debug cho máy ARM 64-bit. Muốn phát hành cần tạo keystore riêng để ký.
