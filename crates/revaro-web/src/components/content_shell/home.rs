//! One mixed history of explicitly opened content, newest first.

use super::*;

#[derive(Clone)]
enum RecentEntry {
    Library(LibraryItem),
    Game(revaro_core::luneri::Game),
}

impl PartialEq for RecentEntry {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Library(left), Self::Library(right)) => {
                left.file.id == right.file.id && left.last_opened == right.last_opened
            }
            (Self::Game(left), Self::Game(right)) => {
                left.id == right.id && left.last_opened == right.last_opened
            }
            _ => false,
        }
    }
}

impl Eq for RecentEntry {}

fn recent_entry_time(entry: &RecentEntry) -> Option<revaro_core::Timestamp> {
    match entry {
        RecentEntry::Library(item) => item.last_opened,
        RecentEntry::Game(game) => game.last_opened,
    }
}

#[component]
pub(crate) fn HomeDashboard(
    items: RwSignal<Vec<LibraryItem>>,
    refresh: RwSignal<u64>,
    on_open: Callback<File>,
    on_navigate: Callback<LibraryPage>,
    on_unauthorized: Callback<()>,
) -> impl IntoView {
    let total = RwSignal::new(0_i64);
    let loading = RwSignal::new(true);
    let more_loading = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let retry = RwSignal::new(0_u64);
    let recent_games = RwSignal::new(Vec::<revaro_core::luneri::Game>::new());
    let generation = RwSignal::new(0_u64);
    let shell = expect_context::<ShellContext>();
    let selection = shell.selection;
    items.set(Vec::new());
    selection.set_library_items(Vec::new());

    let load = Callback::new(move |more: bool| {
        if more && (loading.get_untracked() || more_loading.get_untracked()) {
            return;
        }
        if more {
            more_loading.set(true);
        } else {
            generation.update(|value| *value += 1);
            loading.set(true);
            more_loading.set(false);
        }
        error.set(String::new());
        let revision = generation.get_untracked();
        let query = LibraryQuery {
            recent: true,
            opened_only: true,
            offset: if more {
                items.with_untracked(Vec::len) as i64
            } else {
                0
            },
            ..Default::default()
        };
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            let result = api::fetch_library(&query).await;
            let games_result = api::luneri::fetch_recent_games().await;
            if generation.try_get_untracked() != Some(revision) {
                return;
            }
            loading.set(false);
            more_loading.set(false);
            match (result, games_result) {
                (Ok(listing), Ok(games_list)) => {
                    total.set(listing.total);
                    recent_games.set(games_list);
                    if more {
                        items.update(|list| list.extend(listing.items));
                    } else {
                        items.set(listing.items);
                    }
                    selection.set_library_items(
                        items
                            .get_untracked()
                            .into_iter()
                            .map(|item| item.file)
                            .collect(),
                    );
                }
                (Err(e), _) | (_, Err(e)) if e.is_unauthorized() => on_unauthorized.run(()),
                (Err(e), _) | (_, Err(e)) => error.set(e.message),
            }
        });
    });
    let recent_entries = Memo::new(move |_| {
        let mut entries = items
            .get()
            .into_iter()
            .map(RecentEntry::Library)
            .chain(recent_games.get().into_iter().map(RecentEntry::Game))
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            recent_entry_time(right)
                .cmp(&recent_entry_time(left))
                .then_with(|| match (left, right) {
                    (RecentEntry::Library(left), RecentEntry::Library(right)) => {
                        left.file.id.cmp(&right.file.id)
                    }
                    (RecentEntry::Game(left), RecentEntry::Game(right)) => left.id.cmp(&right.id),
                    _ => std::cmp::Ordering::Equal,
                })
        });
        entries
    });
    crate::components::view_memory::install_scroll_restore(
        shell.scroll_restore,
        Signal::derive(move || !loading.get() && !more_loading.get()),
        Signal::derive(move || items.with(Vec::len)),
        Signal::derive(move || items.with(|items| items.len() as i64) < total.get()),
        Callback::new(move |()| load.run(true)),
    );
    Effect::new(move |_| {
        let _ = (refresh.get(), retry.get());
        load.run(false);
    });

    view! {
        <section class="home-section" aria-label="最近使用" aria-busy=move || (loading.get() || more_loading.get()).to_string()>
            <header><h2>"最近使用"</h2></header>
            <div class="home-content-row" class:selection-mode=move || selection.enabled.get()>
                <Show when=move || loading.get() && items.get().is_empty() fallback=|| ()>
                    <div class="home-loading" role="status" aria-label="正在加载最近使用">
                        <div class="spinner"></div><span>"正在加载…"</span>
                    </div>
                </Show>
                <Show when=move || !loading.get() && error.get().is_empty() && recent_entries.get().is_empty() fallback=|| ()>
                    <div class="home-empty">
                        <strong>"还没有最近使用的内容"</strong>
                        <p>"打开过的书籍、音乐、图片、视频和 Galgame 会显示在这里"</p>
                        <button class="secondary" on:click=move |_| on_navigate.run(LibraryPage::Files)>"前往文件"</button>
                    </div>
                </Show>
                <For each=move || recent_entries.get()
                    key=|entry| match entry { RecentEntry::Library(item) => format!("file:{}", item.file.id), RecentEntry::Game(game) => format!("game:{}", game.id) }
                    children=move |entry| {
                        match entry {
                            RecentEntry::Library(item) => {
                                let file = item.file.clone();
                                let open_file = file.clone();
                                let selected_id = file.id.clone();
                                let background_id = file.id.clone();
                                let detail = item.last_opened.map(|stamp| format_date(&stamp.to_rfc3339())).unwrap_or_default();
                                view! {
                                    <article class="home-card"
                                        data-selection-ids=serde_json::to_string(&vec![file.id.clone()]).unwrap_or_default()
                                        on:click=move |event| selection.toggle_from_card_background(event, &background_id)
                                        class:selected=move || selection.ids.with(|ids| ids.contains(&selected_id))>
                                        <SelectionCheckbox id=file.id.clone() name=file.name.clone() selection=selection />
                                        <button class="home-item" aria-label=format!("打开 {}", file.name)
                                            on:click=move |_| on_open.run(open_file.clone())>
                                            <FileCard name=file.name.clone() detail=Signal::derive(move || detail.clone()) is_video=classify::is_video(&file)>
                                                <LibraryCover item=item.clone() />
                                            </FileCard>
                                        </button>
                                    </article>
                                }.into_any()
                            }
                            RecentEntry::Game(game) => {
                                let name = game.name.clone();
                                let aria_name = name.clone();
                                let cover_name = name.clone();
                                let cover_id = game.id.clone();
                                let cover_version = game.updated_at.clone();
                                let detail = game.last_opened.map(|stamp| format_date(&stamp.to_rfc3339())).unwrap_or_default();
                                view! {
                                    <article class="home-card game-card">
                                        <a class="home-item" href=format!("/p/{}", game.short_id) target="_blank" rel="noopener noreferrer" aria-label=format!("启动 {}", aria_name)>
                                            <FileCard name=name.clone() detail=Signal::derive(move || detail.clone())>
                                                {if game.has_cover {view! {<img class="game-cover" src=format!("/api/library/games/{cover_id}/cover?v={}",js_sys::encode_uri_component(&cover_version)) alt=format!("{} 封面",cover_name) loading="lazy" />}.into_any()}else{view!{<div class="game-cover-placeholder">{icons::play()}<span>{cover_name}</span></div>}.into_any()}}
                                                <span class="game-start">{icons::play()}"开始游戏"</span>
                                            </FileCard>
                                        </a>
                                    </article>
                                }.into_any()
                            }
                        }
                    } />
            </div>
            <Show when=move || !error.get().is_empty() fallback=|| ()>
                <div class="library-error" role="alert">{move || error.get()}
                    <button aria-label="重试最近使用" on:click=move |_| retry.update(|value| *value += 1)>"重试"</button>
                </div>
            </Show>
            <Show when=move || !loading.get() && error.get().is_empty() && (items.get().len() as i64) < total.get() fallback=|| ()>
                <div class="library-load-more">
                    <button class="secondary" disabled=move || more_loading.get() on:click=move |_| load.run(true)>
                        {move || if more_loading.get() { "正在加载…" } else { "加载更多" }}
                    </button>
                </div>
            </Show>
        </section>
    }
}
