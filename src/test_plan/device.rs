//! What of a change only a phone or tablet can show: a gesture, the camera, a notification. Read from the packages it
//! uses and the platform its files are for. What to try there is the reader's to decide.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;

use serde_json::{Value, json};

use super::{Item, packages};
use crate::report::Report;

/// What a package does on the device. An entry also stands for the package's subpaths.
const PACKAGES: [(&str, &str); 52] = [
    ("react-native-gesture-handler", "gestures"),
    ("react-native-draggable-flatlist", "gestures"),
    ("react-native-keyboard-controller", "on-screen keyboard"),
    ("expo-haptics", "haptics"),
    ("react-native-haptic-feedback", "haptics"),
    ("expo-camera", "camera"),
    ("react-native-vision-camera", "camera"),
    ("expo-image-picker", "photo picker"),
    ("react-native-image-picker", "photo picker"),
    ("expo-media-library", "photo library"),
    ("expo-document-picker", "file picker"),
    ("expo-notifications", "notifications"),
    ("@notifee/react-native", "notifications"),
    ("@react-native-firebase/messaging", "notifications"),
    ("react-native-onesignal", "notifications"),
    ("expo-location", "location"),
    ("react-native-geolocation-service", "location"),
    ("@react-native-community/geolocation", "location"),
    ("react-native-maps", "maps"),
    ("expo-maps", "maps"),
    ("expo-sensors", "motion sensors"),
    ("react-native-sensors", "motion sensors"),
    ("@kingstinct/react-native-healthkit", "health data"),
    ("react-native-health", "health data"),
    ("react-native-health-connect", "health data"),
    ("expo-local-authentication", "Face ID or fingerprint"),
    ("react-native-biometrics", "Face ID or fingerprint"),
    ("react-native-keychain", "secure storage"),
    ("expo-secure-store", "secure storage"),
    ("expo-apple-authentication", "Sign in with Apple"),
    ("@invertase/react-native-apple-authentication", "Sign in with Apple"),
    ("@react-native-google-signin/google-signin", "Google sign-in"),
    ("expo-iap", "in-app purchases"),
    ("react-native-iap", "in-app purchases"),
    ("react-native-purchases", "in-app purchases"),
    ("expo-background-task", "background work"),
    ("expo-background-fetch", "background work"),
    ("expo-task-manager", "background work"),
    ("expo-calendar", "calendar"),
    ("expo-contacts", "contacts"),
    ("expo-audio", "sound"),
    ("expo-av", "sound or video"),
    ("expo-video", "video"),
    ("react-native-video", "video"),
    ("expo-speech", "speech"),
    ("react-native-ble-plx", "Bluetooth"),
    ("react-native-nfc-manager", "NFC"),
    ("expo-keep-awake", "keeping the screen on"),
    ("expo-screen-orientation", "screen rotation"),
    ("expo-sharing", "share sheet"),
    ("react-native-share", "share sheet"),
    ("@expo/ui", "native controls"),
];

/// The names of React Native itself that do the same.
const REACT_NATIVE: [(&str, &str); 6] = [
    ("PanResponder", "gestures"),
    ("KeyboardAvoidingView", "on-screen keyboard"),
    ("Keyboard", "on-screen keyboard"),
    ("Vibration", "haptics"),
    ("PermissionsAndroid", "permissions"),
    ("Share", "share sheet"),
];

/// One thing to try on a device.
pub struct Check {
    pub feature: String,
    /// None for code of one platform.
    pub package: Option<String>,
    /// The changed declarations that use it.
    pub used_by: BTreeSet<u32>,
}

/// The config wins over the built-in list, and `""` there takes a package off it.
fn feature<'a>(own: &'a BTreeMap<String, String>, spec: &str, name: &str) -> Option<&'a str> {
    let under = |p: &str| spec == p || spec.strip_prefix(p).is_some_and(|rest| rest.starts_with('/'));
    // The longest entry: `@acme/kit/camera` before `@acme/kit`.
    if let Some((_, what)) = own.iter().filter(|(p, _)| under(p)).max_by_key(|(p, _)| p.len()) {
        return (!what.is_empty()).then_some(what);
    }
    if spec == "react-native" {
        return REACT_NATIVE.iter().find(|(n, _)| *n == name).map(|(_, f)| *f);
    }
    // Wraps the whole app, and is no gesture.
    if name == "GestureHandlerRootView" {
        return None;
    }
    PACKAGES.iter().find(|(p, _)| under(p)).map(|(_, f)| *f)
}

/// The phone platforms a file is for, by its name (`Sheet.ios.tsx`).
fn platform(file: &str) -> Option<&'static str> {
    let name = file.rsplit('/').next()?;
    let mut parts = name.rsplit('.').skip(1);
    match parts.next()? {
        "ios" => Some("iOS only"),
        "android" => Some("Android only"),
        "native" => Some("iOS and Android only"),
        _ => None,
    }
}

/// `said`: per item, for an action of a store, the words in its lines.
pub fn find(rep: &Report, items: &[Item], said: &[Option<HashSet<String>>]) -> Vec<Check> {
    let g = &rep.built.graph;
    let own = &rep.cfg.end_to_end.device;
    let mut out: BTreeMap<(Option<String>, String), BTreeSet<u32>> = BTreeMap::new();
    for (it, said) in items.iter().zip(said) {
        // One step: a function that wraps the package. A component that wraps it did not change.
        let uses = packages::near(rep, it.node, said.as_ref(), &HashSet::default(), 1);
        for (_, u) in uses.iter().filter(|(n, _)| *n == it.node || !g.node_name[*n as usize].starts_with(char::is_uppercase)) {
            if let Some(f) = feature(own, &u.spec, &u.imported) {
                out.entry((Some(u.spec.clone()), f.to_string())).or_default().insert(it.node);
            }
        }
        if let Some(p) = platform(rep.file(g.node_file[it.node as usize])) {
            out.entry((None, p.to_string())).or_default().insert(it.node);
        }
    }
    let mut out: Vec<Check> = out.into_iter().map(|((package, feature), used_by)| Check { feature, package, used_by }).collect();
    out.sort_by(|a, b| (&a.feature, &a.package).cmp(&(&b.feature, &b.package)));
    out
}

pub fn text(rep: &Report, list: &[Check], few: usize) {
    if list.is_empty() {
        return;
    }
    println!("  Check on a device");
    for c in list.iter().take(few) {
        let ids: Vec<String> = c.used_by.iter().map(|&n| rep.decl_id(n)).collect();
        let package = c.package.as_ref().map_or(String::new(), |p| format!(" ({p})"));
        println!("    {}{}  {}", rep.b(&c.feature), rep.d(&package), super::out::some(&ids, 2));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
}

impl Check {
    pub fn json(&self, rep: &Report) -> Value {
        json!({ "feature": self.feature, "package": self.package, "used_by": self.used_by.iter().map(|&n| rep.decl_id(n)).collect::<Vec<_>>() })
    }
}
