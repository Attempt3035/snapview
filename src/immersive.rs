use android_activity::AndroidApp;
use eframe::egui::Context;
use jni::{JValue, jni_sig, jni_str, objects::JObject, refs::Global};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn install(ctx: &Context, app: AndroidApp) {
    let focused = AtomicBool::new(false);
    ctx.on_begin_pass(
        "android immersive mode",
        std::sync::Arc::new(move |ctx| {
            let active = ctx.input(|i| i.focused);
            let was_active = focused.swap(active, Ordering::Relaxed);
            if active && !was_active {
                hide_bars(&app);
            }
        }),
    );
}

fn hide_bars(app: &AndroidApp) {
    let activity = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        // NativeActivity owns the VM and global Activity reference for this callback.
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let raw = activity.activity_as_ptr() as jni::sys::jobject;
            let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
            let window = env
                .call_method(
                    activity,
                    jni_str!("getWindow"),
                    jni_sig!("()Landroid/view/Window;"),
                    &[],
                )?
                .l()?;
            let decor = env
                .call_method(
                    &window,
                    jni_str!("getDecorView"),
                    jni_sig!("()Landroid/view/View;"),
                    &[],
                )?
                .l()?;
            // API 30+: hide systemBars(), allowing a swipe to reveal them temporarily.
            let sdk = env
                .get_static_field(
                    jni_str!("android/os/Build$VERSION"),
                    jni_str!("SDK_INT"),
                    jni_sig!("I"),
                )?
                .i()?;
            if sdk >= 30 {
                let controller = env
                    .call_method(
                        &window,
                        jni_str!("getInsetsController"),
                        jni_sig!("()Landroid/view/WindowInsetsController;"),
                        &[],
                    )?
                    .l()?;
                if !controller.is_null() {
                    env.call_method(
                        &controller,
                        jni_str!("setSystemBarsBehavior"),
                        jni_sig!("(I)V"),
                        &[JValue::Int(2)],
                    )?;
                    env.call_method(
                        &controller,
                        jni_str!("hide"),
                        jni_sig!("(I)V"),
                        &[JValue::Int(7)],
                    )?;
                    return Ok(());
                }
            }
            // Android 8–10: IMMERSIVE_STICKY | FULLSCREEN | HIDE_NAVIGATION.
            env.call_method(
                &decor,
                jni_str!("setSystemUiVisibility"),
                jni_sig!("(I)V"),
                &[JValue::Int(0x1006)],
            )?;
            Ok(())
        });
        if let Err(err) = result {
            eprintln!("Cannot hide Android system bars: {err}");
        }
    }));
}
