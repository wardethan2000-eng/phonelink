//! Modal picker for forwarding a text, image, or file to one or more chats.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};

use super::conversation_list::build_avatar;
use super::thread_view::{ForwardItem, file_icon};
use crate::core::contacts::{contact_suggestions, normalize_phone};
use crate::core::messages::ForwardChat;
use crate::core::search;

/// Maximum chat rows shown at once so opening the dialog stays instant even
/// with hundreds of conversations; typing narrows the full list.
const MAX_SHOWN_CHATS: usize = 80;

/// One destination chosen in the Forward dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardTarget {
    Thread { thread_id: i64, name: String },
    Address { address: String, name: String },
}

impl ForwardTarget {
    pub fn label(&self) -> &str {
        match self {
            Self::Thread { name, .. } => name,
            Self::Address { address, name } => {
                if name.is_empty() {
                    address
                } else {
                    name
                }
            }
        }
    }

    fn key(&self) -> TargetKey {
        match self {
            Self::Thread { thread_id, .. } => TargetKey::Thread(*thread_id),
            Self::Address { address, .. } => TargetKey::Address(normalize_phone(address)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetKey {
    Thread(i64),
    Address(String),
}

fn chat_title(c: &ForwardChat) -> String {
    if c.is_group {
        if c.display_name.is_empty() { "Group".into() } else { c.display_name.clone() }
    } else if !c.display_name.is_empty() {
        c.display_name.clone()
    } else if !c.address.is_empty() {
        c.address.clone()
    } else {
        "Unknown".into()
    }
}

fn chat_subtitle(c: &ForwardChat, title: &str) -> Option<String> {
    if c.archived {
        return Some(if c.is_group {
            format!("Archived · Group ({})", c.addresses.len())
        } else {
            "Archived".into()
        });
    }
    if c.is_group {
        return Some(format!("Group · {} people", c.addresses.len()));
    }
    if !c.address.is_empty() && c.address != title {
        return Some(c.address.clone());
    }
    None
}

fn chat_matches(c: &ForwardChat, needle: &str) -> bool {
    let Some(q) = search::fold_query(needle) else {
        return true;
    };
    let title = chat_title(c);
    search::fold_query(&title).is_some_and(|n| n.contains(&q))
        || c.address.to_lowercase().contains(&q)
        || search::number_matches(&c.addresses, needle)
}

fn preview_card(item: &ForwardItem) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    card.add_css_class("forward-preview");
    card.set_margin_start(12);
    card.set_margin_end(12);
    card.set_margin_top(10);
    match item {
        ForwardItem::Text(text) => {
            let icon = gtk::Image::from_icon_name(&super::icons::resolve("mail-forward-symbolic"));
            icon.add_css_class("dim-label");
            icon.set_valign(gtk::Align::Start);
            icon.set_margin_top(2);
            card.append(&icon);
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let label = gtk::Label::new(Some(&collapsed));
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.set_lines(2);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            card.append(&label);
        }
        ForwardItem::Attachment { attachment, local_path, display_name, is_image } => {
            if *is_image
                && let Some(p) = local_path.as_deref()
                && super::decodable_image(p).is_some()
            {
                let picture = gtk::Picture::new();
                picture.set_can_shrink(true);
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_overflow(gtk::Overflow::Hidden);
                picture.add_css_class("forward-thumb");
                picture.set_size_request(44, 44);
                let pic_weak = picture.downgrade();
                let decode_path = p.to_path_buf();
                glib::spawn_future_local(async move {
                    let decoded = gtk::gio::spawn_blocking(move || {
                        gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(&decode_path, 88, 88, true)
                            .ok()
                            .map(|pb| pb.apply_embedded_orientation().unwrap_or(pb))
                            .map(|pb| {
                                (pb.read_pixel_bytes(), pb.width(), pb.height(), pb.rowstride() as usize, pb.has_alpha())
                            })
                    })
                    .await;
                    if let (Some(pic), Ok(Some((bytes, w, h, stride, alpha)))) = (pic_weak.upgrade(), decoded) {
                        let format = if alpha { gtk::gdk::MemoryFormat::R8g8b8a8 } else { gtk::gdk::MemoryFormat::R8g8b8 };
                        let tex = gtk::gdk::MemoryTexture::new(w, h, format, &bytes, stride);
                        pic.set_paintable(Some(&tex));
                    }
                });
                let cw = adw::Clamp::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .maximum_size(44)
                    .tightening_threshold(44)
                    .child(&picture)
                    .build();
                let ch = adw::Clamp::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .maximum_size(44)
                    .tightening_threshold(44)
                    .child(&cw)
                    .build();
                card.append(&ch);
            } else {
                let icon = gtk::Image::from_icon_name(&super::icons::resolve(file_icon(&attachment.mime_type)));
                super::scale::icon(&icon, 28);
                icon.set_valign(gtk::Align::Center);
                card.append(&icon);
            }
            let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
            col.set_valign(gtk::Align::Center);
            col.set_hexpand(true);
            let heading = if *is_image { "Photo" } else { display_name.as_str() };
            let title = gtk::Label::new(Some(heading));
            title.set_halign(gtk::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::Middle);
            title.set_single_line_mode(true);
            col.append(&title);
            let sub = if local_path.is_none() {
                Some("Will download from your phone")
            } else if *is_image {
                Some(display_name.as_str())
            } else {
                None
            };
            if let Some(sub) = sub {
                let cap = gtk::Label::new(Some(sub));
                cap.set_halign(gtk::Align::Start);
                cap.set_ellipsize(pango::EllipsizeMode::Middle);
                cap.set_single_line_mode(true);
                cap.add_css_class("dim-label");
                cap.add_css_class("caption");
                col.append(&cap);
            }
            card.append(&col);
        }
    }
    card
}

fn target_row(
    avatar: gtk::Widget,
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
) -> (gtk::ListBoxRow, gtk::Image) {
    let row = gtk::ListBoxRow::new();
    let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    hbox.set_margin_top(8);
    hbox.set_margin_bottom(8);
    hbox.set_margin_start(12);
    hbox.set_margin_end(12);
    hbox.append(&avatar);

    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_valign(gtk::Align::Center);
    col.set_hexpand(true);
    let name = gtk::Label::new(Some(title));
    name.set_halign(gtk::Align::Start);
    name.set_ellipsize(pango::EllipsizeMode::End);
    name.set_single_line_mode(true);
    col.append(&name);
    if let Some(sub) = subtitle {
        let cap = gtk::Label::new(Some(sub));
        cap.set_halign(gtk::Align::Start);
        cap.set_ellipsize(pango::EllipsizeMode::End);
        cap.set_single_line_mode(true);
        cap.add_css_class("dim-label");
        cap.add_css_class("caption");
        col.append(&cap);
    }
    hbox.append(&col);

    let check = gtk::Image::from_icon_name("object-select-symbolic");
    check.add_css_class("forward-check");
    check.set_valign(gtk::Align::Center);
    check.set_opacity(if selected { 1.0 } else { 0.0 });
    hbox.append(&check);

    row.set_child(Some(&hbox));
    (row, check)
}

/// Show a modal picker to choose one or more conversations/contacts to forward
/// `item` to, then invoke `on_confirm` with the chosen targets.
pub fn show_forward_dialog(
    parent: Option<&gtk::Window>,
    item: &ForwardItem,
    chats: Vec<ForwardChat>,
    contacts: HashMap<String, String>,
    on_confirm: impl Fn(Vec<ForwardTarget>) + 'static,
) {
    let window = adw::Window::new();
    window.set_title(Some("Forward"));
    window.set_modal(true);
    window.set_default_size(400, 560);
    if let Some(root) = parent {
        window.set_transient_for(Some(root));
    }

    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = adw::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    let cancel = gtk::Button::with_label("Cancel");
    header.pack_start(&cancel);
    let send_btn = gtk::Button::with_label("Forward");
    send_btn.add_css_class("suggested-action");
    send_btn.set_sensitive(false);
    header.pack_end(&send_btn);
    column.append(&header);

    column.append(&preview_card(item));

    let chosen_box = gtk::FlowBox::new();
    chosen_box.set_selection_mode(gtk::SelectionMode::None);
    chosen_box.set_margin_start(12);
    chosen_box.set_margin_end(12);
    chosen_box.set_margin_top(8);
    chosen_box.set_column_spacing(6);
    chosen_box.set_row_spacing(6);
    chosen_box.set_visible(false);
    column.append(&chosen_box);

    let entry = gtk::SearchEntry::new();
    entry.set_placeholder_text(Some("Search chats or contacts…"));
    entry.set_margin_start(12);
    entry.set_margin_end(12);
    entry.set_margin_top(8);
    entry.set_margin_bottom(8);
    column.append(&entry);

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let scroll_box = gtk::Box::new(gtk::Orientation::Vertical, 0);

    let chats_list = gtk::ListBox::new();
    chats_list.set_selection_mode(gtk::SelectionMode::None);
    chats_list.set_activate_on_single_click(true);
    chats_list.add_css_class("navigation-sidebar");
    scroll_box.append(&chats_list);

    let more_hint = gtk::Label::new(Some("Type a name or number to search older chats"));
    more_hint.add_css_class("dim-label");
    more_hint.add_css_class("caption");
    more_hint.set_margin_top(6);
    more_hint.set_margin_bottom(6);
    more_hint.set_visible(false);
    scroll_box.append(&more_hint);

    let contacts_header = gtk::Label::new(Some("Contacts"));
    contacts_header.set_halign(gtk::Align::Start);
    contacts_header.set_margin_start(16);
    contacts_header.set_margin_top(10);
    contacts_header.set_margin_bottom(4);
    contacts_header.add_css_class("heading");
    contacts_header.add_css_class("dim-label");
    contacts_header.set_visible(false);
    scroll_box.append(&contacts_header);

    let contacts_list = gtk::ListBox::new();
    contacts_list.set_selection_mode(gtk::SelectionMode::None);
    contacts_list.set_activate_on_single_click(true);
    contacts_list.add_css_class("navigation-sidebar");
    scroll_box.append(&contacts_list);

    let empty_hint = gtk::Label::new(Some("No matching chats or contacts"));
    empty_hint.add_css_class("dim-label");
    empty_hint.set_margin_top(32);
    empty_hint.set_visible(false);
    scroll_box.append(&empty_hint);

    scrolled.set_child(Some(&scroll_box));
    column.append(&scrolled);
    window.set_content(Some(&column));

    let chat_phones: Vec<String> =
        chats.iter().filter(|c| !c.is_group).map(|c| normalize_phone(&c.address)).filter(|n| !n.is_empty()).collect();

    let chosen: Rc<RefCell<Vec<ForwardTarget>>> = Rc::default();
    let shown_chats: Rc<RefCell<Vec<(ForwardTarget, gtk::Image)>>> = Rc::default();
    let shown_contacts: Rc<RefCell<Vec<(ForwardTarget, gtk::Image)>>> = Rc::default();

    let is_selected = {
        let chosen = chosen.clone();
        Rc::new(move |t: &ForwardTarget| {
            let key = t.key();
            chosen.borrow().iter().any(|c| c.key() == key)
        })
    };

    let sync_checks: Rc<dyn Fn()> = {
        let (is_selected, shown_chats, shown_contacts) =
            (is_selected.clone(), shown_chats.clone(), shown_contacts.clone());
        Rc::new(move || {
            for (t, img) in shown_chats.borrow().iter() {
                img.set_opacity(if is_selected(t) { 1.0 } else { 0.0 });
            }
            for (t, img) in shown_contacts.borrow().iter() {
                img.set_opacity(if is_selected(t) { 1.0 } else { 0.0 });
            }
        })
    };

    let refresh_chosen: Rc<dyn Fn()> = {
        let (chosen, chosen_box, send_btn, sync_checks) =
            (chosen.clone(), chosen_box.clone(), send_btn.clone(), sync_checks.clone());
        Rc::new(move || {
            while let Some(c) = chosen_box.first_child() {
                chosen_box.remove(&c);
            }
            let list = chosen.borrow().clone();
            for target in &list {
                let chip = gtk::Box::new(gtk::Orientation::Horizontal, 2);
                chip.add_css_class("card");
                let l = gtk::Label::new(Some(target.label()));
                l.set_margin_start(8);
                l.set_ellipsize(pango::EllipsizeMode::End);
                l.set_max_width_chars(22);
                chip.append(&l);
                let x = gtk::Button::from_icon_name("window-close-symbolic");
                x.add_css_class("flat");
                x.add_css_class("circular");
                x.set_tooltip_text(Some("Remove"));
                let (chosen_c, box_c, btn_c, checks_c, key) =
                    (chosen.clone(), chosen_box.clone(), send_btn.clone(), sync_checks.clone(), target.key());
                x.connect_clicked(move |b| {
                    chosen_c.borrow_mut().retain(|c| c.key() != key);
                    if let Some(child) = b.parent().and_then(|chip| chip.parent()) {
                        box_c.remove(&child);
                    }
                    let n = chosen_c.borrow().len();
                    box_c.set_visible(n > 0);
                    btn_c.set_sensitive(n > 0);
                    btn_c.set_label(&if n > 1 { format!("Forward ({n})") } else { "Forward".into() });
                    checks_c();
                });
                chip.append(&x);
                chosen_box.append(&chip);
            }
            let n = list.len();
            chosen_box.set_visible(n > 0);
            send_btn.set_sensitive(n > 0);
            send_btn.set_label(&if n > 1 { format!("Forward ({n})") } else { "Forward".into() });
            sync_checks();
        })
    };

    let toggle: Rc<dyn Fn(ForwardTarget)> = {
        let (chosen, refresh_chosen) = (chosen.clone(), refresh_chosen.clone());
        Rc::new(move |target: ForwardTarget| {
            {
                let mut list = chosen.borrow_mut();
                let key = target.key();
                if let Some(idx) = list.iter().position(|c| c.key() == key) {
                    list.remove(idx);
                } else {
                    list.push(target);
                }
            }
            refresh_chosen();
        })
    };

    let refresh_list: Rc<dyn Fn(&str)> = {
        let (chats_list, contacts_list, contacts_header, more_hint, empty_hint) = (
            chats_list.clone(),
            contacts_list.clone(),
            contacts_header.clone(),
            more_hint.clone(),
            empty_hint.clone(),
        );
        let (shown_chats, shown_contacts, is_selected) =
            (shown_chats.clone(), shown_contacts.clone(), is_selected.clone());
        Rc::new(move |query: &str| {
            super::clear_list_box(&chats_list);
            super::clear_list_box(&contacts_list);
            let mut chat_entries = Vec::new();
            let mut contact_entries = Vec::new();
            let searching = !query.trim().is_empty();
            let all_archived = chats.iter().all(|c| c.archived);

            let mut total_matching = 0usize;
            for c in &chats {
                if !searching && c.archived && !all_archived {
                    continue;
                }
                if !chat_matches(c, query) {
                    continue;
                }
                total_matching += 1;
                if chat_entries.len() >= MAX_SHOWN_CHATS {
                    continue;
                }
                let title = chat_title(c);
                let sub = chat_subtitle(c, &title);
                let target = ForwardTarget::Thread { thread_id: c.thread_id, name: title.clone() };
                let avatar = build_avatar(&c.display_name, &c.address, c.is_group, c.addresses.len());
                let (row, check) = target_row(avatar, &title, sub.as_deref(), is_selected(&target));
                chats_list.append(&row);
                chat_entries.push((target, check));
            }
            more_hint.set_visible(!searching && total_matching > MAX_SHOWN_CHATS);

            if searching {
                let found = contact_suggestions(&query.to_lowercase(), &contacts, &chat_phones);
                for (name, phone) in found {
                    let title = if name.is_empty() { phone.clone() } else { name.clone() };
                    let sub = (!name.is_empty() && name != phone).then_some(phone.as_str());
                    let target = ForwardTarget::Address { address: phone.clone(), name: title.clone() };
                    let avatar = build_avatar(&name, &phone, false, 1);
                    let (row, check) = target_row(avatar, &title, sub, is_selected(&target));
                    contacts_list.append(&row);
                    contact_entries.push((target, check));
                }
            }
            contacts_header.set_visible(!contact_entries.is_empty());
            empty_hint.set_visible(chat_entries.is_empty() && contact_entries.is_empty());
            *shown_chats.borrow_mut() = chat_entries;
            *shown_contacts.borrow_mut() = contact_entries;
        })
    };

    refresh_list("");

    let confirm: Rc<dyn Fn()> = {
        let (window, chosen, on_confirm) = (window.clone(), chosen.clone(), Rc::new(on_confirm));
        Rc::new(move || {
            let targets = chosen.borrow().clone();
            if targets.is_empty() {
                return;
            }
            window.close();
            on_confirm(targets);
        })
    };

    {
        let refresh_list = refresh_list.clone();
        entry.connect_search_changed(move |e| refresh_list(&e.text()));
    }
    {
        let (toggle, shown_chats) = (toggle.clone(), shown_chats.clone());
        chats_list.connect_row_activated(move |_, row| {
            let pick = usize::try_from(row.index()).ok().and_then(|i| shown_chats.borrow().get(i).map(|x| x.0.clone()));
            if let Some(t) = pick {
                toggle(t);
            }
        });
    }
    {
        let (toggle, shown_contacts) = (toggle.clone(), shown_contacts.clone());
        contacts_list.connect_row_activated(move |_, row| {
            let pick =
                usize::try_from(row.index()).ok().and_then(|i| shown_contacts.borrow().get(i).map(|x| x.0.clone()));
            if let Some(t) = pick {
                toggle(t);
            }
        });
    }
    {
        let (toggle, shown_chats, shown_contacts, confirm) =
            (toggle.clone(), shown_chats.clone(), shown_contacts.clone(), confirm.clone());
        entry.connect_activate(move |e| {
            if e.text().trim().is_empty() {
                confirm();
                return;
            }
            let first = shown_chats
                .borrow()
                .first()
                .map(|x| x.0.clone())
                .or_else(|| shown_contacts.borrow().first().map(|x| x.0.clone()));
            if let Some(t) = first {
                toggle(t);
                e.set_text("");
            }
        });
    }
    {
        let w = window.clone();
        cancel.connect_clicked(move |_| w.close());
    }
    {
        let confirm = confirm.clone();
        send_btn.connect_clicked(move |_| confirm());
    }
    let esc = gtk::EventControllerKey::new();
    {
        let w = window.clone();
        esc.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(esc);
    window.present();
    entry.grab_focus();
}
