//! "Source" page: a folder (with or without subfolders) or up to 100
//! hand-picked photos.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::{gio, glib};

use super::logic::merge_files;
use super::thumbnails::Thumbnails;
use crate::settings::{keys, Settings, SourceMode};
use crate::source::{PhotoScan, PhotoSource, ScanPoll, SourceConfig, EXTENSIONS, MAX_FILES};

pub fn build(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Source"))
        .icon_name("folder-pictures-symbolic")
        .build();

    // ---- Mode ---------------------------------------------------------------
    let mode_group = adw::PreferencesGroup::new();
    let mode_row = adw::ComboRow::builder()
        .title(gettext("Show photos from"))
        .model(&gtk::StringList::new(&[
            &gettext("A folder"),
            &gettext("Individual photos"),
        ]))
        .build();
    super::bind_enum_combo(settings, keys::SOURCE_MODE, &mode_row);
    mode_group.add(&mode_row);
    page.add(&mode_group);

    let folder_group = folder_group(window, settings);
    let files_group = files_group(window, settings);
    page.add(&folder_group);
    page.add(&files_group);

    let sync = {
        let settings = settings.clone();
        move || {
            let folder = settings.source_mode() == SourceMode::Folder;
            folder_group.set_visible(folder);
            files_group.set_visible(!folder);
        }
    };
    sync();
    settings
        .gio()
        .connect_changed(Some(keys::SOURCE_MODE), move |_, _| sync());
    page
}

// ---- Folder mode ------------------------------------------------------------

fn folder_group(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Folder"))
        .description(gettext(
            "Every photo in the folder is shown; there is no limit.",
        ))
        .build();

    let folder_row = adw::ActionRow::builder()
        .title(gettext("Folder"))
        .subtitle_selectable(true)
        .build();
    let choose = gtk::Button::builder()
        .label(gettext("Choose…"))
        .valign(gtk::Align::Center)
        .build();
    folder_row.add_suffix(&choose);
    folder_row.set_activatable_widget(Some(&choose));
    group.add(&folder_row);

    let recursive_row = adw::SwitchRow::builder()
        .title(gettext("Include subfolders"))
        .build();
    settings
        .gio()
        .bind(keys::RECURSIVE, &recursive_row, "active")
        .build();
    group.add(&recursive_row);

    let count_row = adw::ActionRow::builder()
        .title(gettext("Photos found"))
        .build();
    let count_label = gtk::Label::new(None);
    count_label.add_css_class("dim-label");
    let spinner = gtk::Spinner::new();
    count_row.add_suffix(&spinner);
    count_row.add_suffix(&count_label);
    group.add(&count_row);

    {
        let window = window.downgrade();
        let settings = settings.clone();
        choose.connect_clicked(move |_| {
            let Some(window) = window.upgrade() else {
                return;
            };
            let dialog = gtk::FileDialog::builder()
                .title(gettext("Choose a photo folder"))
                .modal(true)
                .initial_folder(&gio::File::for_path(settings.effective_folder()))
                .build();
            let settings = settings.clone();
            glib::spawn_future_local(async move {
                if let Ok(folder) = dialog.select_folder_future(Some(&window)).await {
                    if let Some(path) = folder.path() {
                        if let Err(err) = settings.set_folder_path(&path) {
                            log::warn!("{err:#}");
                        }
                    }
                }
            });
        });
    }

    // Live counter: rescans when the folder or the subfolder switch changes.
    let counter = Rc::new(FolderCounter {
        label: count_label,
        spinner,
        scan: RefCell::new(None),
        timer: RefCell::new(None),
        found: Cell::new(0),
    });
    let refresh = {
        let settings = settings.clone();
        let counter = counter.clone();
        move || {
            folder_row.set_subtitle(&display_path(&settings.effective_folder()));
            if settings.source_mode() == SourceMode::Folder {
                counter.start(&settings);
            } else {
                counter.stop();
            }
        }
    };
    refresh();
    let refresh = Rc::new(refresh);
    for key in [keys::FOLDER_PATH, keys::RECURSIVE, keys::SOURCE_MODE] {
        let refresh = refresh.clone();
        settings
            .gio()
            .connect_changed(Some(key), move |_, _| refresh());
    }
    group
}

/// Counts the photos of the folder on the scanner thread, polling it from
/// a timer so the UI never waits for the disk.
struct FolderCounter {
    label: gtk::Label,
    spinner: gtk::Spinner,
    scan: RefCell<Option<PhotoScan>>,
    timer: RefCell<Option<glib::SourceId>>,
    found: Cell<usize>,
}

impl FolderCounter {
    fn start(self: &Rc<Self>, settings: &Settings) {
        self.stop();
        let config = SourceConfig::Folder {
            path: settings.effective_folder(),
            recursive: settings.recursive(),
        };
        *self.scan.borrow_mut() = Some(PhotoSource::new(config, false).scan());
        self.found.set(0);
        self.spinner.set_spinning(true);
        self.spinner.set_visible(true);
        self.show(false);
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.poll() {
                glib::ControlFlow::Continue
            } else {
                this.timer.take();
                glib::ControlFlow::Break
            }
        });
        *self.timer.borrow_mut() = Some(id);
    }

    /// Drains what the scanner found; `false` once it is done.
    fn poll(&self) -> bool {
        let mut done = false;
        if let Some(scan) = self.scan.borrow().as_ref() {
            loop {
                match scan.poll() {
                    ScanPoll::Photo(_) => self.found.set(self.found.get() + 1),
                    ScanPoll::Pending => break,
                    ScanPoll::Done => {
                        done = true;
                        break;
                    }
                }
            }
        }
        self.show(done);
        if done {
            self.scan.take();
            self.spinner.set_spinning(false);
            self.spinner.set_visible(false);
        }
        !done
    }

    fn show(&self, done: bool) {
        let n = self.found.get();
        let text = if done {
            ngettext("{} photo", "{} photos", n as u32).replace("{}", &n.to_string())
        } else {
            gettext("Searching… {}").replace("{}", &n.to_string())
        };
        self.label.set_label(&text);
    }

    fn stop(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
        self.scan.take(); // dropping it cancels the scan
        self.spinner.set_spinning(false);
        self.spinner.set_visible(false);
    }
}

fn display_path(path: &Path) -> String {
    let home = glib::home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

// ---- Individual photos ------------------------------------------------------

fn files_group(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Photos"))
        .build();

    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(gettext("Add photos"))
        .build();
    add.add_css_class("flat");
    let clear = gtk::Button::builder()
        .icon_name("edit-clear-all-symbolic")
        .tooltip_text(gettext("Remove all"))
        .build();
    clear.add_css_class("flat");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    header.append(&add);
    header.append(&clear);
    group.set_header_suffix(Some(&header));

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.add_css_class("boxed-list");
    let empty = adw::ActionRow::builder()
        .title(gettext("No photos yet"))
        .subtitle(gettext("Use the + button to add up to 100 photos."))
        .build();
    list.set_placeholder(Some(&empty));
    group.add(&list);

    let thumbnails = Thumbnails::new();
    let rebuild = {
        let settings = settings.clone();
        let group = group.downgrade();
        let add = add.downgrade();
        let clear = clear.downgrade();
        let list = list.downgrade();
        move || {
            let (Some(group), Some(add), Some(clear), Some(list)) = (
                group.upgrade(),
                add.upgrade(),
                clear.upgrade(),
                list.upgrade(),
            ) else {
                return;
            };
            let files = settings.files();
            group.set_description(Some(&format!("{}/{MAX_FILES}", files.len())));
            add.set_sensitive(files.len() < MAX_FILES);
            clear.set_sensitive(!files.is_empty());
            list.remove_all();
            thumbnails.retain(&files);
            for path in &files {
                list.append(&file_row(&settings, &thumbnails, path));
            }
        }
    };
    rebuild();
    settings
        .gio()
        .connect_changed(Some(keys::FILES), move |_, _| rebuild());

    {
        let settings = settings.clone();
        clear.connect_clicked(move |_| {
            if let Err(err) = settings.set_files(&[]) {
                log::warn!("{err:#}");
            }
        });
    }
    {
        let window = window.downgrade();
        let settings = settings.clone();
        add.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                add_photos(&window, &settings);
            }
        });
    }
    group
}

fn file_row(settings: &Settings, thumbnails: &Thumbnails, path: &Path) -> adw::ActionRow {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&name))
        .subtitle(glib::markup_escape_text(
            &path.parent().map(display_path).unwrap_or_default(),
        ))
        .build();
    let image = gtk::Image::from_icon_name("image-x-generic-symbolic");
    image.set_pixel_size(48);
    image.set_size_request(48, 48);
    image.add_css_class("thumbnail");
    if path.exists() {
        thumbnails.show(path, &image);
    } else {
        image.set_icon_name(Some("image-missing-symbolic"));
        row.set_subtitle(&gettext("Not found"));
    }
    row.add_prefix(&image);

    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Remove"))
        .valign(gtk::Align::Center)
        .build();
    remove.add_css_class("flat");
    let settings = settings.clone();
    let path: PathBuf = path.to_owned();
    remove.connect_clicked(move |_| {
        let files: Vec<PathBuf> = settings
            .files()
            .into_iter()
            .filter(|p| *p != path)
            .collect();
        if let Err(err) = settings.set_files(&files) {
            log::warn!("{err:#}");
        }
    });
    row.add_suffix(&remove);
    row
}

fn image_filter() -> gtk::FileFilter {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("Photos")));
    for ext in EXTENSIONS {
        filter.add_suffix(ext);
    }
    filter
}

fn add_photos(window: &adw::PreferencesWindow, settings: &Settings) {
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    let filter = image_filter();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(gettext("Add photos"))
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    if let Some(dir) = settings
        .files()
        .last()
        .and_then(|p| p.parent().map(Path::to_owned))
        .or_else(|| glib::user_special_dir(glib::UserDirectory::Pictures))
    {
        dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
    }
    let window = window.clone();
    let settings = settings.clone();
    glib::spawn_future_local(async move {
        let Ok(model) = dialog.open_multiple_future(Some(&window)).await else {
            return;
        };
        let picked = (0..model.n_items())
            .filter_map(|i| model.item(i).and_downcast::<gio::File>())
            .filter_map(|file| file.path());
        let merged = merge_files(&settings.files(), picked);
        if let Err(err) = settings.set_files(&merged.files) {
            log::warn!("{err:#}");
        }
        if merged.dropped > 0 {
            let text = ngettext(
                "The limit is 100 photos: {} photo was not added.",
                "The limit is 100 photos: {} photos were not added.",
                merged.dropped as u32,
            )
            .replace("{}", &merged.dropped.to_string());
            super::toast(&window, &text);
        } else if merged.duplicates > 0 && merged.added == 0 {
            super::toast(&window, &gettext("Those photos are already in the list."));
        }
    });
}
