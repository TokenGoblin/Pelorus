//! What a window finds of the last one's cookies (ADR 054), through px-net's session
//! state and a profile on disk.
#![cfg(test)]

mod common;

mod profile {
    use super::common::fx::{TempDir, psl};
    use px_net::cookie::{Cookie, Jar};
    use px_net::partition::{Origin, PartitionKey};
    use px_net::secure::Keep;
    use px_store::profile::{Profile, ProfileError};

    /// A profile that keeps cookies.
    fn keeping(d: &TempDir) -> Profile {
        let p = Profile::open(d.path()).unwrap();
        p.set_remember_sites(true).unwrap();
        p
    }

    /// Every file and directory under the profile's root.
    fn everything(d: &TempDir) -> Vec<String> {
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).into_iter().flatten() {
                let path = e.unwrap().path();
                out.push(path.file_name().unwrap().to_string_lossy().into_owned());
                walk(&path, out);
            }
        }
        let mut out = Vec::new();
        walk(d.path(), &mut out);
        out.sort_unstable();
        out
    }

    fn key(top: &str, host: &str) -> PartitionKey {
        PartitionKey::new(&psl(), top, Origin::new("https", host, 443).unwrap()).unwrap()
    }

    /// The names of what a fresh window finds for `k`'s partition.
    fn found(p: &Profile, k: &PartitionKey) -> Vec<String> {
        let mut jar = Jar::new();
        p.load(&psl(), k, &mut jar);
        let mut names: Vec<String> = jar.partition(k).iter().map(|c| c.name.clone()).collect();
        names.sort_unstable();
        names
    }

    fn cookies(set: &[(&PartitionKey, &str)]) -> Vec<Cookie> {
        let mut jar = Jar::new();
        for (k, line) in set {
            jar.store(&psl(), k, line).unwrap();
        }
        set.first()
            .map(|(k, _)| jar.partition(k).to_vec())
            .unwrap_or_default()
    }

    #[test]
    fn what_a_site_asked_to_keep_is_there_next_time() {
        let d = TempDir::new("profile-keep");
        let (www, login) = (
            key("a.example", "www.a.example"),
            key("a.example", "login.a.example"),
        );
        let third = key("a.example", "ads.b.example");
        {
            let p = keeping(&d);
            let all = cookies(&[
                (&login, "sid=1; Domain=a.example; Secure; Max-Age=3600"),
                (&www, "theme=dark; Expires=Wed, 21 Oct 2099 07:28:00 GMT"),
                (&www, "tmp=1"),
                (&third, "track=1; Secure; SameSite=None; Max-Age=3600"),
            ]);
            assert_eq!(all.len(), 4);
            p.save(&psl(), &www, &all);
        }
        let p = Profile::open(d.path()).unwrap();
        // Not the session cookie, and not the third party's.
        assert_eq!(found(&p, &login), ["sid", "theme"]);
        let mut jar = Jar::new();
        p.load(&psl(), &www, &mut jar);
        let to = |k| -> Vec<&str> {
            let sent = jar.cookies_for(k, "/", false);
            sent.iter().map(|c| c.name.as_str()).collect()
        };
        assert_eq!(to(&login), ["sid"], "each goes where it did");
        // No other site finds them, nor does the same host inside another's page.
        assert!(found(&p, &key("c.example", "www.a.example")).is_empty());
        // Signed out, and the file agrees.
        p.save(&psl(), &www, &[]);
        assert!(found(&p, &www).is_empty());
    }

    #[test]
    fn nothing_is_written_until_the_reader_turns_it_on() {
        let d = TempDir::new("profile-off");
        let www = key("a.example", "www.a.example");
        let sid = cookies(&[(&www, "sid=1; Max-Age=3600")]);
        let p = Profile::open(d.path()).unwrap();
        assert!(!p.settings().remember_sites);
        p.save(&psl(), &www, &sid);
        assert!(found(&p, &www).is_empty());
        assert!(everything(&d).is_empty(), "{:?}", everything(&d));
        // And leaving it off is no change to write down.
        p.set_remember_sites(false).unwrap();
        assert!(everything(&d).is_empty());
    }

    #[test]
    fn turning_it_off_deletes_what_was_kept() {
        let d = TempDir::new("profile-turned-off");
        let www = key("a.example", "www.a.example");
        let sid = cookies(&[(&www, "sid=findme; Max-Age=3600")]);
        let p = keeping(&d);
        p.save(&psl(), &www, &sid);
        assert_eq!(found(&p, &www), ["sid"]);
        drop(p);
        let p = Profile::open(d.path()).unwrap();
        assert!(p.settings().remember_sites, "it stays on");
        p.set_remember_sites(false).unwrap();
        // Nothing but the empty file that says which window has the profile.
        let mut left = [px_brand::CONFIG_DIR, "lock"];
        left.sort_unstable();
        assert_eq!(everything(&d), left);
        assert!(found(&p, &www).is_empty());
        p.save(&psl(), &www, &sid);
        drop(p);
        let p = Profile::open(d.path()).unwrap();
        assert!(!p.settings().remember_sites);
        // On again begins with nothing.
        p.set_remember_sites(true).unwrap();
        assert!(found(&p, &www).is_empty());
    }

    #[test]
    fn a_store_left_behind_is_deleted_and_settings_that_say_nothing_are_off() {
        let d = TempDir::new("profile-left");
        drop(keeping(&d));
        let settings = d.path().join(px_brand::CONFIG_DIR).join("settings");
        for text in ["", "remember-sites", "remember-sites = yes", "x = on"] {
            std::fs::write(&settings, text).unwrap();
            let p = Profile::open(d.path()).unwrap();
            assert!(!p.settings().remember_sites, "{text:?}");
            assert!(!everything(&d).contains(&"store".to_string()));
        }
    }

    #[test]
    fn history_is_kept_only_when_asked_and_bookmarks_when_made() {
        use px_store::places::{Bookmarks, History};
        let d = TempDir::new("profile-places");
        let mut been = History::default();
        been.visit("https://a.example/findme", "A", 5);
        let p = Profile::open(d.path()).unwrap();
        p.save_history(&been).unwrap();
        assert!(p.history().list().is_empty() && everything(&d).is_empty());

        let mut marks = Bookmarks::default();
        marks.add("https://b.example/", "B");
        p.save_bookmarks(&marks).unwrap();
        p.set_keep_history(true).unwrap();
        p.save_history(&been).unwrap();
        drop(p);
        let p = Profile::open(d.path()).unwrap();
        // One switch does not move the other.
        assert!(p.settings().keep_history && !p.settings().remember_sites);
        p.set_remember_sites(true).unwrap();
        assert!(p.settings().keep_history);
        assert_eq!(p.history(), been);
        assert_eq!(p.bookmarks().unwrap(), marks);

        p.set_keep_history(false).unwrap();
        assert!(p.history().list().is_empty());
        assert!(!everything(&d).contains(&"history".to_string()));
        assert_eq!(p.bookmarks().unwrap(), marks, "made to be found again");
        p.save_bookmarks(&Bookmarks::default()).unwrap();
        assert!(!everything(&d).contains(&"bookmarks".to_string()));
    }

    #[test]
    fn tabs_are_kept_only_when_asked() {
        use px_store::places::{KeptTab, Tabs};
        let d = TempDir::new("profile-tabs");
        let tab = |url: &str, title: &str| KeptTab {
            url: url.into(),
            title: title.into(),
        };
        let open = Tabs {
            list: vec![
                tab("https://a.example/?x=1#y", "A\tand B"),
                tab("/home/me/ä.html", ""),
            ],
            active: 1,
        };
        let p = Profile::open(d.path()).unwrap();
        let other = Tabs {
            list: vec![tab("https://b.example/", "window")],
            active: 0,
        };
        let all = [open.clone(), Tabs::default(), other.clone()];
        p.save_tabs(&all).unwrap();
        assert!(p.tabs().is_empty() && everything(&d).is_empty());
        p.set_keep_tabs(true).unwrap();
        p.save_tabs(&all).unwrap();
        drop(p);
        let p = Profile::open(d.path()).unwrap();
        assert!(p.settings().keep_tabs && !p.settings().keep_history);
        let kept = p.tabs();
        assert_eq!((kept.len(), &kept[1]), (2, &other));
        let kept = &kept[0];
        assert_eq!(
            (kept.active, kept.list[1].clone()),
            (1, open.list[1].clone())
        );
        assert_eq!(kept.list[0].title, "A and B");
        p.set_keep_tabs(false).unwrap();
        assert!(p.tabs().is_empty());
        assert!(!everything(&d).contains(&"tabs".to_string()));
    }

    #[test]
    fn an_address_has_a_partition_like_any_site() {
        let d = TempDir::new("profile-address");
        let router = key("192.168.1.1", "192.168.1.1");
        let p = keeping(&d);
        p.save(&psl(), &router, &cookies(&[(&router, "sid=1; Max-Age=60")]));
        assert_eq!(found(&p, &router), ["sid"]);
        assert!(found(&p, &key("192.168.1.2", "192.168.1.2")).is_empty());
    }

    #[test]
    fn one_window_has_the_profile() {
        let d = TempDir::new("profile-lock");
        let first = keeping(&d);
        assert!(matches!(Profile::open(d.path()), Err(ProfileError::InUse)));
        drop(first);
        assert!(Profile::open(d.path()).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn the_directory_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new("profile-mode");
        let dir = d.path().join(px_brand::CONFIG_DIR);
        let mode = || std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        drop(keeping(&d));
        assert_eq!(mode(), 0o700);
        // One that was made some other way is put right.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        drop(Profile::open(d.path()).unwrap());
        assert_eq!(mode(), 0o700);
    }

    #[test]
    fn a_profile_that_cannot_be_read_is_left_alone() {
        let d = TempDir::new("profile-foreign");
        let store = d.path().join(px_brand::CONFIG_DIR).join("store");
        drop(keeping(&d));
        let log = std::fs::read_dir(&store).unwrap().next().unwrap();
        let log = log.unwrap().path();
        std::fs::write(&log, b"something else entirely").unwrap();
        assert!(matches!(
            Profile::open(d.path()),
            Err(ProfileError::Store(_))
        ));
        assert_eq!(std::fs::read(&log).unwrap(), b"something else entirely");
    }

    #[test]
    fn programs_are_let_in_only_when_that_is_turned_on_and_what_they_do_is_noted() {
        let d = TempDir::new("programs");
        let p = Profile::open(d.path()).unwrap();
        assert!(!p.settings().let_programs);
        p.set_let_programs(true).unwrap();
        // One line each, whatever is in it.
        p.note_program("a\nb").unwrap();
        p.note_program(&"\u{e9}".repeat(5000)).unwrap();
        drop(p);
        let p = Profile::open(d.path()).unwrap();
        assert!(p.settings().let_programs);
        let dir = d.path().join(px_brand::CONFIG_DIR);
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let log = read("programs.log");
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" UTC  a b"), "{}", lines[0]);
        assert!(lines[1].len() < 2200);
        // It does not grow for ever.
        for _ in 0..1100 {
            p.note_program(&"x".repeat(2000)).unwrap();
        }
        assert!(read("programs.log").len() < 2 << 20);
        assert!(read("programs.old.log").len() < (1 << 20) + 4096);
        p.set_let_programs(false).unwrap();
        assert!(!everything(&d).contains(&"settings".to_string()));
        assert!(everything(&d).contains(&"programs.log".to_string()));
    }
}
