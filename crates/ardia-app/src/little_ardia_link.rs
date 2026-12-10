use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ardia_engine::{EngineEvent, EngineProfileId, EngineTabId};
use ardia_state::ProfileId;
use ardia_state::actions::Action;
use ardia_state::windows::WindowKind;

use crate::coordinator::AppCoordinator;

pub const EXTENSION_ID: &str = "dlgbgbembiiiodfifcoggapmacjghalf";
const OPEN_PREFIX: &str = "chrome-extension://dlgbgbembiiiodfifcoggapmacjghalf/open.html#";
const REPEAT_WINDOW: Duration = Duration::from_millis(2000);

#[derive(Default)]
pub struct LittleArdiaLinkBook {
    extension: Option<Option<PathBuf>>,
    loaded: HashSet<EngineProfileId>,
    handled_tabs: HashSet<EngineTabId>,
    last_opened: Option<(String, Instant)>,
}

pub fn bundled_extension_in(resources: &Path) -> Option<PathBuf> {
    let path = resources.join("Extensions").join("little-ardia-link-menu");
    path.join("manifest.json").is_file().then_some(path)
}

pub fn bundled_extension() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    bundled_extension_in(&contents.join("Resources"))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hi = hex_value(*bytes.get(at + 1)?)?;
            let lo = hex_value(*bytes.get(at + 2)?)?;
            out.push((hi << 4) | lo);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn link_of(url: &str) -> Option<String> {
    let encoded = url.strip_prefix(OPEN_PREFIX)?;
    let decoded = percent_decode(encoded)?;
    let bytes = decoded.as_bytes();
    let is_web = bytes
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"http://"))
        || bytes
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"https://"));
    is_web.then_some(decoded)
}

impl AppCoordinator {
    fn little_ardia_link_extension(&self) -> Option<PathBuf> {
        let mut bridge = self.bridge.lock();
        bridge
            .little_ardia_link
            .extension
            .get_or_insert_with(bundled_extension)
            .clone()
    }

    fn finish_little_ardia_link_load(
        &self,
        profile: &ProfileId,
        id: EngineProfileId,
        answer: ardia_engine::EngineResult<Option<String>>,
    ) {
        match answer {
            Ok(Some(loaded)) if !loaded.is_empty() => {
                self.bridge.lock().little_ardia_link.loaded.insert(id);
            }
            Ok(_) => {
                log::warn!("[little-ardia-link] component load returned no extension id");
            }
            Err(problem) => {
                log::warn!("[little-ardia-link] component load failed for {profile}: {problem}");
            }
        }
    }

    pub(crate) fn little_ardia_link_profile_loaded(
        &self,
        profile: &ProfileId,
        id: EngineProfileId,
    ) {
        if profile.is_incognito() {
            return;
        }
        if self.bridge.lock().little_ardia_link.loaded.contains(&id) {
            return;
        }
        let Some(path) = self.little_ardia_link_extension() else {
            return;
        };
        let Some(engine) = self.engine() else {
            return;
        };
        let mut reply = engine.load_component_extension(id, &path.to_string_lossy());
        if let Some(answer) = reply.try_take() {
            self.finish_little_ardia_link_load(profile, id, answer);
            return;
        }
        let me = self.weak();
        let profile = profile.clone();
        self.spawn(async move {
            let answer = reply.await;
            if let Some(me) = me.upgrade() {
                me.finish_little_ardia_link_load(&profile, id, answer);
            }
        });
    }

    pub(crate) fn handle_little_ardia_link_tab(
        &self,
        tab: EngineTabId,
        url: &str,
        profile: Option<ProfileId>,
    ) -> bool {
        let Some(link) = link_of(url) else {
            return false;
        };
        if !self
            .bridge
            .lock()
            .little_ardia_link
            .handled_tabs
            .insert(tab)
        {
            return true;
        }
        let state_tab = self.state_tab(tab);
        let fallback_profile = state_tab.as_ref().and_then(|id| {
            self.store
                .snapshot()
                .tab(id.as_str())
                .map(|t| t.profile_id.clone())
        });
        if let Some(state_tab) = state_tab {
            self.dispatch_quietly(Action::CloseTabs {
                tabs: vec![state_tab],
                last_closes_window: false,
            });
        } else {
            let mut bridge = self.bridge.lock();
            bridge.pending_links.remove(&tab);
            bridge.closing_tabs.insert(tab);
            drop(bridge);
            if let Some(engine) = self.engine() {
                let _ = engine.close_now(tab);
            }
        }
        let repeat = {
            let mut bridge = self.bridge.lock();
            let now = Instant::now();
            let seen = bridge
                .little_ardia_link
                .last_opened
                .as_ref()
                .is_some_and(|(prev, at)| {
                    prev == &link && now.saturating_duration_since(*at) < REPEAT_WINDOW
                });
            bridge.little_ardia_link.last_opened = Some((link.clone(), now));
            seen
        };
        if !repeat {
            let target_profile = profile.or(fallback_profile).map(|p| {
                if p.is_incognito() {
                    p.incognito_original()
                } else {
                    p
                }
            });
            self.dispatch_quietly(Action::OpenWindow {
                kind: WindowKind::LittleArdia,
                profile: target_profile,
                url: Some(link),
                frame: None,
            });
            self.mark_dirty();
        }
        true
    }

    pub(crate) fn swallowed_by_little_ardia_link(&self, event: &EngineEvent) -> bool {
        match event {
            EngineEvent::UrlChanged { tab, url } => {
                self.handle_little_ardia_link_tab(*tab, url, None)
            }
            EngineEvent::DocumentCommitted { tab } => self
                .engine()
                .and_then(|engine| engine.tab_info(*tab).ok())
                .is_some_and(|info| self.handle_little_ardia_link_tab(*tab, &info.url, None)),
            EngineEvent::TabWillClose { tab } | EngineEvent::TabRemoved { tab, .. } => {
                self.bridge
                    .lock()
                    .little_ardia_link
                    .handled_tabs
                    .remove(tab);
                false
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub fn set_little_ardia_link_extension(&self, path: Option<PathBuf>) {
        self.bridge.lock().little_ardia_link.extension = Some(path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ardia_engine::{BrowserEngine, EngineEvent, MockBrowserEngine, OpenTab};
    use ardia_state::persistence::session::{LoadOptions, SessionData};
    use ardia_state::{BrowserState, BrowserStore, ProfileId};

    use super::*;
    use crate::coordinator::CoordinatorConfig;

    fn pump_all(app: &AppCoordinator) {
        for _ in 0..12 {
            if app.pump().rounds == 0 && app.poll_parked() == 0 {
                break;
            }
        }
    }

    fn mock_app() -> (Arc<AppCoordinator>, Arc<MockBrowserEngine>) {
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch("unit"),
        ));
        let mock = Arc::new(MockBrowserEngine::started());
        let engine: Arc<dyn BrowserEngine> = mock.clone();
        let app = AppCoordinator::new(store, engine, CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        pump_all(&app);
        (app, mock)
    }

    #[test]
    fn link_of_parses_web_urls_and_rejects_others() {
        let page = "chrome-extension://dlgbgbembiiiodfifcoggapmacjghalf/open.html#";
        assert_eq!(
            link_of(&format!("{page}https%3A%2F%2Fexample.com%2Fa%3Fb%3D1%23c")),
            Some("https://example.com/a?b=1#c".into())
        );
        assert_eq!(
            link_of(&format!("{page}HTTP%3A%2F%2Fexample.com")),
            Some("HTTP://example.com".into())
        );
        assert_eq!(link_of(&format!("{page}javascript%3Aalert(1)")), None);
        assert_eq!(
            link_of(&format!("{page}file%3A%2F%2F%2Fetc%2Fpasswd")),
            None
        );
        assert_eq!(link_of(&format!("{page}%E0%A4%A")), None);
        assert_eq!(
            link_of(
                "chrome-extension://otherextensionidaaaaaaaaaaaaaaaa/open.html#https%3A%2F%2Fexample.com"
            ),
            None
        );
        assert_eq!(link_of("https://example.com"), None);
    }

    #[test]
    fn the_bundled_extension_is_found_under_resources() {
        let root =
            std::env::temp_dir().join(format!("ardia-little-link-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ext = root.join("Extensions").join("little-ardia-link-menu");
        assert_eq!(bundled_extension_in(&root), None);
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(ext.join("manifest.json"), "{}").unwrap();
        assert_eq!(bundled_extension_in(&root), Some(ext));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn loaded_profile_tracks_loaded_non_incognito_profiles() {
        let (app, mock) = mock_app();
        app.set_little_ardia_link_extension(Some("little-ardia-link-fixture".into()));
        let profile = futures::executor::block_on(mock.load_profile("Default")).unwrap();
        let otr = futures::executor::block_on(mock.off_the_record_profile(profile)).unwrap();
        let default_id = ProfileId::from("default");
        let main_id = app.store().snapshot().window_order[0].clone();
        app.little_ardia_link_profile_loaded(&default_id, profile);
        app.little_ardia_link_profile_loaded(&default_id, profile);
        app.little_ardia_link_profile_loaded(&ProfileId::incognito(&main_id, &default_id), otr);
        let loaded = &app.bridge.lock().little_ardia_link.loaded;
        assert!(loaded.contains(&profile));
        assert!(!loaded.contains(&otr));
    }

    #[test]
    fn extension_link_tab_closes_helper_tab_and_opens_little_ardia() {
        let (app, mock) = mock_app();
        let main_id = app.store().snapshot().window_order[0].clone();
        let engine_win = app.engine_window(&main_id).unwrap();
        let profile = mock.default_profile().unwrap();
        let helper = mock
            .open_tab(
                engine_win,
                OpenTab {
                    url: "chrome-extension://dlgbgbembiiiodfifcoggapmacjghalf/open.html#https%3A%2F%2Fexample.com%2Fdocs".into(),
                    profile,
                    foreground: false,
                    container: None,
                },
            )
            .unwrap();
        pump_all(&app);
        let state = app.store().snapshot();
        let little: Vec<_> = state
            .windows
            .values()
            .filter(|w| w.kind == WindowKind::LittleArdia)
            .collect();
        assert_eq!(little.len(), 1);
        let tab = state.tab(little[0].tab_ids[0].as_str()).unwrap();
        assert_eq!(tab.url, "https://example.com/docs");
        assert!(mock.tab_info(helper).is_err());
    }

    #[test]
    fn blank_extension_tab_that_navigates_to_open_url_is_closed_and_opens_little_ardia() {
        let (app, mock) = mock_app();
        let main_id = app.store().snapshot().window_order[0].clone();
        let engine_win = app.engine_window(&main_id).unwrap();
        let profile = mock.default_profile().unwrap();
        let helper = mock
            .open_tab(
                engine_win,
                OpenTab {
                    url: "about:blank".into(),
                    profile,
                    foreground: false,
                    container: None,
                },
            )
            .unwrap();
        pump_all(&app);
        assert!(app.state_tab(helper).is_some());
        mock.emit(EngineEvent::UrlChanged {
            tab: helper,
            url: "chrome-extension://dlgbgbembiiiodfifcoggapmacjghalf/open.html#https%3A%2F%2Fardia.dev%2F".into(),
        });
        pump_all(&app);
        let state = app.store().snapshot();
        let little: Vec<_> = state
            .windows
            .values()
            .filter(|w| w.kind == WindowKind::LittleArdia)
            .collect();
        assert_eq!(little.len(), 1);
        let tab = state.tab(little[0].tab_ids[0].as_str()).unwrap();
        assert_eq!(tab.url, "https://ardia.dev/");
        assert!(app.state_tab(helper).is_none());
    }
}
