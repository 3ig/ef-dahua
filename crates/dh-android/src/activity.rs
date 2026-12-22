//! Calls the methods of `MainActivity.java`.

use std::path::Path;

use dh_app::system::Android;
use jni::errors::{Error, Result};
use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use slint::android::AndroidApp;

pub struct Activity {
    java: JavaVM,
    activity: GlobalRef,
}

impl Activity {
    pub fn new(app: &AndroidApp) -> Result<Self> {
        // SAFETY: both pointers are valid for as long as `app` is there, and the
        // activity is not deleted here, because `JObject` does not own it.
        let (java, activity) = unsafe {
            (
                JavaVM::from_raw(app.vm_as_ptr().cast())?,
                JObject::from_raw(app.activity_as_ptr().cast()),
            )
        };
        let activity = java.attach_current_thread()?.new_global_ref(activity)?;
        Ok(Self { java, activity })
    }

    /// Call a method that takes a text and gives one back, which may be empty.
    fn ask(&self, method: &str, text: &str) -> std::result::Result<Option<String>, String> {
        let answer: String = self.call(|env, activity| {
            let text = env.new_string(text)?;
            let args = [JValue::Object(&text)];
            let kind = "(Ljava/lang/String;)Ljava/lang/String;";
            let answer = JString::from(env.call_method(activity, method, kind, &args)?.l()?);
            let answer = env.get_string(&answer)?.into();
            Ok(answer)
        })?;
        Ok(Some(answer).filter(|a| !a.is_empty()))
    }

    /// Run something in Java. If that throws, the message is the error.
    fn call<T>(
        &self,
        work: impl FnOnce(&mut JNIEnv, &JObject) -> Result<T>,
    ) -> std::result::Result<T, String> {
        let mut env = self
            .java
            .attach_current_thread()
            .map_err(|e| e.to_string())?;
        let done = work(&mut env, self.activity.as_obj());
        done.map_err(|e| match e {
            Error::JavaException => message(&mut env).unwrap_or_else(|_| e.to_string()),
            e => e.to_string(),
        })
    }
}

fn message(env: &mut JNIEnv) -> Result<String> {
    let thrown = env.exception_occurred()?;
    env.exception_clear()?;
    let mut ask = |method| {
        env.call_method(&thrown, method, "()Ljava/lang/String;", &[])?
            .l()
    };
    let mut text = ask("getMessage")?;
    if text.is_null() {
        text = ask("toString")?;
    }
    let text = JString::from(text);
    let text = env.get_string(&text)?.into();
    Ok(text)
}

/// Nothing depends on these, so a failure is only written to the log.
fn log(result: std::result::Result<(), String>) {
    if let Err(e) = result {
        eprintln!("Android: {e}");
    }
}

impl Android for Activity {
    fn open(&self, what: &str) {
        log(self.call(|env, activity| {
            let what = env.new_string(what)?;
            let args = [JValue::Object(&what)];
            env.call_method(activity, "open", "(Ljava/lang/String;)V", &args)?;
            Ok(())
        }));
    }

    fn publish(&self, file: &Path) -> std::result::Result<Option<String>, String> {
        self.ask("publish", &file.to_string_lossy())
    }

    fn decoder(&self, kind: &str) -> Option<String> {
        self.ask("decoder", kind).ok().flatten()
    }

    fn keep_awake(&self, on: bool) {
        log(self.call(|env, activity| {
            env.call_method(activity, "keepAwake", "(Z)V", &[on.into()])?;
            Ok(())
        }));
    }

    fn hide_bars(&self, on: bool) {
        log(self.call(|env, activity| {
            env.call_method(activity, "hideBars", "(Z)V", &[on.into()])?;
            Ok(())
        }));
    }

    fn is_television(&self) -> bool {
        let answer =
            self.call(|env, activity| env.call_method(activity, "isTelevision", "()Z", &[])?.z());
        answer.unwrap_or_default()
    }

    fn install(&self, file: &Path) -> std::result::Result<(), String> {
        self.ask("install", &file.to_string_lossy()).map(drop)
    }

    fn put_away(&self) {
        log(self.call(|env, activity| {
            env.call_method(activity, "putAway", "()V", &[])?;
            Ok(())
        }));
    }
}
