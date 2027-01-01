//! The settings as the window sees them: each change is saved at once, and a change of the file
//! from elsewhere is shown at once.

use crate::config::{self, Config, Loaded, Locked};
use gtk::glib;
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use toml_edit::Value;

type Follower = Rc<dyn Fn(&Store)>;

pub struct Store {
    path: PathBuf,
    now: RefCell<Loaded>,
    /// The last change could not be saved.
    error: RefCell<Option<String>>,
    followers: RefCell<Vec<Follower>>,
}

impl Store {
    pub fn open(path: PathBuf) -> anyhow::Result<Rc<Self>> {
        let (sender, changes) = async_channel::unbounded();
        let watched = config::start(path.clone(), move |loaded| {
            sender.send_blocking(loaded).is_ok()
        });
        // Without it the window still works, but does not see what others change.
        let (now, error) = match watched {
            Ok(now) => (now, None),
            Err(error) => (config::load(&path), Some(format!("{error:#}"))),
        };
        let store = Rc::new(Self {
            path,
            now: RefCell::new(now),
            error: RefCell::new(error),
            followers: RefCell::default(),
        });
        let weak = Rc::downgrade(&store);
        glib::spawn_future_local(async move {
            while let Ok(loaded) = changes.recv().await {
                let Some(store) = weak.upgrade() else { break };
                if *store.now.borrow() != loaded {
                    store.now.replace(loaded);
                    store.tell();
                }
            }
        });
        Ok(store)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn config(&self) -> Config {
        self.now.borrow().config.clone()
    }

    pub fn locked(&self) -> Option<Locked> {
        config::locked(&self.path)
    }

    pub fn value(&self, name: &str) -> Value {
        let now = self.now.borrow();
        now.config
            .value(name)
            .unwrap_or_else(|| panic!("no setting {name}"))
    }

    /// What the user should know, in their language.
    pub fn problems(&self) -> Vec<String> {
        let error = self.error.borrow();
        let now = self.now.borrow();
        error.iter().chain(&now.problems).cloned().collect()
    }

    /// Calls it now and after each change.
    pub fn follow(&self, follower: impl Fn(&Store) + 'static) {
        follower(self);
        self.followers.borrow_mut().push(Rc::new(follower));
    }

    fn tell(&self) {
        // A follower can set a value, which comes back here.
        let followers = self.followers.borrow().clone();
        for follower in followers {
            follower(self);
        }
    }

    pub fn set(&self, name: &str, value: Value) {
        if self.value(name).to_string() == value.to_string() {
            return;
        }
        let saved = config::save(&self.path, name, value.clone());
        if saved.is_ok() {
            let mut now = self.now.borrow_mut();
            // The controls only offer what is allowed.
            let wrong = now.config.set(name, &value);
            debug_assert_eq!(wrong, Ok(()));
        }
        // After a mistake the control goes back to what is in the file.
        self.error.replace(saved.err().map(|e| format!("{e:#}")));
        self.tell();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Stored;
    use std::{cell::Cell, fs};

    /// Lets the main loop run until it is true.
    fn wait(until: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let late = Rc::new(Cell::new(false));
        let timer = glib::timeout_add_local_once(
            std::time::Duration::from_secs(5),
            glib::clone!(
                #[strong]
                late,
                move || late.set(true)
            ),
        );
        while !until() && !late.get() {
            context.iteration(true);
        }
        assert!(until(), "nothing happened");
        timer.remove();
    }

    #[test]
    fn saves_and_follows_the_file() {
        let folder =
            std::env::temp_dir().join(format!("linux-island-store-{}", std::process::id()));
        let file = folder.join("config.toml");
        let store = Store::open(file.clone()).unwrap();
        let seen = Rc::new(Cell::new(0.));
        store.follow(glib::clone!(
            #[strong]
            seen,
            move |store| seen.set(store.config().peek_duration)
        ));
        assert_eq!(seen.get(), 2.);

        store.set("peek_duration", 4.0.store());
        assert_eq!(seen.get(), 4.);
        assert_eq!(fs::read_to_string(&file).unwrap(), "peek_duration = 4\n");

        fs::write(&file, "peek_duration = 5").unwrap();
        wait(|| seen.get() == 5.);

        // What cannot be saved is not shown as if it was.
        fs::write(&file, "peek_duration = ").unwrap();
        wait(|| !store.problems().is_empty());
        store.set("peek_duration", 3.0.store());
        assert_eq!(seen.get(), 5.);
        assert_eq!(fs::read_to_string(&file).unwrap(), "peek_duration = ");
        fs::remove_dir_all(folder).unwrap();
    }
}
