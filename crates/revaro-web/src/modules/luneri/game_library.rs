//! Manual game catalog, using the library card, menu and modal primitives.
use crate::components::{
    dialogs::DialogBackdrop,
    file_card::FileCard,
    icons,
    menu::{ActionMenu, MenuIcon},
    selection::SelectionCheckbox,
    workspace::ShellContext,
};

use crate::{api, browser};
use leptos::prelude::*;
use revaro_core::{
    luneri::{Game, SaveGame},
    model::{File, FileKind},
};
use wasm_bindgen::JsCast;

#[component]
pub fn GameLibrary(query: RwSignal<String>, on_unauthorized: Callback<()>) -> impl IntoView {
    let shell = expect_context::<ShellContext>();
    let selection = shell.selection;
    let games = RwSignal::new(Vec::<Game>::new());
    let loading = RwSignal::new(true);
    let error = RwSignal::new(String::new());
    let revision = RwSignal::new(0_u64);
    let editor = RwSignal::new(None::<Option<Game>>);
    let deleting = RwSignal::new(None::<Vec<Game>>);
    let resetting = RwSignal::new(None::<Game>);
    let busy = RwSignal::new(false);
    let picture_settings = RwSignal::new(None::<Game>);
    let feedback = Callback::new(move |e: api::RequestError| {
        if e.is_unauthorized() {
            on_unauthorized.run(());
        } else {
            error.set(e.message);
        }
    });
    Effect::new(move |_| {
        let _ = revision.get();
        loading.set(true);
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            match api::luneri::fetch_games().await {
                Ok(list) => {
                    games.set(list);
                    error.set(String::new());
                }
                Err(e) => feedback.run(e),
            }
            loading.set(false);
        });
    });
    // Poll only while imported games are being prepared. No player UI is added.
    Effect::new(move |_| {
        if games.with(|list| {
            list.iter()
                .any(|g| matches!(g.runtime_status.as_deref(), Some("queued" | "processing")))
        }) {
            let handle = leptos::leptos_dom::helpers::set_timeout_with_handle(
                move || revision.update(|r| *r += 1),
                std::time::Duration::from_secs(3),
            );
            if let Ok(handle) = handle {
                on_cleanup(move || handle.clear());
            }
        }
    });
    let visible = Memo::new(move |_| {
        let q = query.get().trim().to_lowercase();
        games
            .get()
            .into_iter()
            .filter(|g| {
                format!("{} {} {}", g.name, g.source_name, g.engine)
                    .to_lowercase()
                    .contains(&q)
            })
            .collect::<Vec<_>>()
    });
    let saved = Callback::new(move |()| {
        editor.set(None);
        revision.update(|r| *r += 1);
    });
    let open_picture_settings = Callback::new(move |game: Game| {
        picture_settings.set(Some(game));
    });
    let close_picture_settings = Callback::new(move |()| picture_settings.set(None));
    let close_delete = Callback::new(move |()| {
        if !busy.get_untracked() {
            deleting.set(None);
        }
    });
    let remove = Callback::new(move |()| {
        let Some(games) = deleting.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            let mut failed = false;
            for game in games {
                if let Err(e) = api::luneri::remove_game(&game.id).await {
                    feedback.run(e);
                    failed = true;
                    break;
                }
            }
            if !failed {
                deleting.set(None);
                revision.update(|r| *r += 1);
            }
            busy.set(false);
        });
    });
    let close_reset = Callback::new(move |()| {
        if !busy.get_untracked() {
            resetting.set(None);
        }
    });
    let reset_progress = Callback::new(move |()| {
        let Some(game) = resetting.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        // Complete storage cleanup even if the library view is unmounted.
        leptos::task::spawn_local(async move {
            match api::luneri::reset_game_progress(&game.id).await {
                Ok(()) => {
                    let _ = resetting.try_set(None);
                }
                Err(e) if e.is_unauthorized() => on_unauthorized.run(()),
                Err(e) => {
                    let _ = error.try_set(e.message);
                }
            }
            let _ = busy.try_set(false);
        });
    });
    view! {
        <main class="library-main game-library">
            <header class="game-library-heading"><div><span class="game-eyebrow">"你的故事，随时继续"</span><h1>"Galgame"</h1><p>"收藏喜欢的世界，点击封面即刻开始。"</p></div><button type="button" class="primary" on:click=move |_|editor.set(Some(None))>{icons::plus()}"添加游戏"</button></header>
            <div class="library-toolbar"><div class="library-tabs"><span class="game-total">"全部游戏"<small>{move ||games.get().len()}</small></span></div><span class="game-library-hint">"ZIP · 7z · 游戏目录"</span></div>
            <Show when=move ||!error.get().is_empty()><div class="library-error" role="alert">{move ||error.get()}<button type="button" on:click=move |_|revision.update(|r|*r+=1)>"重试"</button></div></Show>
            <Show when=move ||selection.enabled.get() && !selection.ids.get().is_empty() fallback=|| ()>
                <GameSelectionToolbar games=games selection=selection editor=editor resetting=resetting deleting=deleting picture_settings=open_picture_settings.clone() />
            </Show>
            <Show when=move ||loading.get() fallback=move ||view! {
                <Show when=move ||visible.get().is_empty()><div class="library-empty"><span>{icons::play()}</span><h2>{move ||if query.get().trim().is_empty(){"下一段故事，从这里开始"}else{"没有找到相关游戏"}}</h2><p>{move ||if query.get().trim().is_empty(){"关联文件中的游戏 ZIP 或目录，建立你的游戏收藏。"}else{"试试游戏名称、源文件名或引擎名称。"}}</p><button type="button" class="primary" on:click=move |_|editor.set(Some(None))>"添加游戏"</button></div></Show>
                <div class="library-grid game-grid" class:selection-mode=move || selection.enabled.get()>
                    <For each=move ||visible.get() key=|g|(g.id.clone(),g.updated_at.clone(),g.runtime_status.clone(),g.runtime_completed) children=move |game| {
                        let cover_id=game.id.clone();let cover_version=game.updated_at.clone();let name=game.name.clone();let card_name=name.clone();let launch_label=format!("启动 {}",name);
                        let engine=revaro_core::luneri::engines::find(&game.engine).map_or(game.engine.as_str(),|adapter|adapter.label).to_owned();
                        let source_kind=if !game.available{"源文件不可用"}else if game.source_name.ends_with(".rvgame"){"运行资源"}else if game.directory{"游戏目录"}else{"封包"};
                        let runtime_hint=match game.runtime_status.as_deref(){Some("processing")|Some("queued")=>game.runtime_total.map(|total|format!(" · 预处理 {}/{}",game.runtime_completed.unwrap_or(0),total)).unwrap_or_else(||" · 预处理中".to_owned()),Some("failed")=>" · 预处理失败（使用原始路径）".to_owned(),Some("ready")=>" · 运行资源就绪".to_owned(),_=>String::new()};
                        let detail=format!("{} · {}{}",engine,source_kind,runtime_hint);
                        let runtime_error=game.runtime_error.clone().unwrap_or_default();
                        let has_runtime_error=!runtime_error.is_empty();
                        let game_id = game.id.clone();
                        let selected_id = game_id.clone();
                        let anchor_game_id = game_id.clone();
                        let card_selected_id = selected_id.clone();
                        view! {<article class="library-card game-card" data-selection-ids=serde_json::to_string(&vec![game_id.clone()]).unwrap_or_default()
                            on:click=move |event|selection.toggle_from_card_background(event,&card_selected_id)
                            class:selected=move ||selection.ids.with(|ids|ids.contains(&selected_id))>
                            <SelectionCheckbox id=game_id.clone() name=game.name.clone() selection=selection />
                            <a class="library-card-open" href=format!("/p/{}",game.short_id) target="_blank" rel="noopener noreferrer" aria-label=launch_label
                                on:click=move |event| {
                                    if selection.enabled.get_untracked() {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        selection.toggle(&anchor_game_id);
                                    }
                                }>
                                <FileCard name=card_name detail=Signal::derive(move ||detail.clone())>
                                    {if game.has_cover {view! {<img class="game-cover" src=format!("/api/library/games/{cover_id}/cover?v={}",js_sys::encode_uri_component(&cover_version)) alt=format!("{} 封面",name) loading="lazy" />}.into_any()}else{view!{<div class="game-cover-placeholder">{icons::play()}<span>{name}</span><small>{engine}</small></div>}.into_any()}}
                                    <span class="game-start">{icons::play()}"开始游戏"</span>
                                </FileCard>
                            </a>
                            <Show when=move ||has_runtime_error><p class="form-error">{runtime_error.clone()}</p></Show>
                            </article>}
                            .into_any()
                    } />
                </div>
            }><div class="library-loading"><div class="spinner"></div><p>"正在打开游戏库…"</p></div></Show>
        </main>
        <Show when=move ||editor.get().is_some()>{move ||editor.get().map(|game|view!{<GameEditor game=game on_close=Callback::new(move |()|editor.set(None)) on_saved=saved on_unauthorized=on_unauthorized />})}</Show>
        <Show when=move ||picture_settings.get().is_some()>{move ||picture_settings.get().map(|game|view!{<GamePictureSettings game=game on_close=close_picture_settings.clone() />})}</Show>
        <Show when=move ||deleting.get().is_some()><DialogBackdrop on_close=close_delete><section class="modal game-remove-dialog" role="dialog" aria-modal="true" aria-label="移除游戏"><header><h2>"移除游戏"</h2><button type="button" disabled=move ||busy.get() aria-label="关闭" on:click=move |_|close_delete.run(())>{icons::x()}</button></header><p>{move ||deleting.get().map(|games|if games.len()==1{format!("将「{}」从游戏库移除？原始 ZIP、目录和浏览器存档都会保留。",games[0].name)}else{format!("将 {} 个游戏从游戏库移除？原始 ZIP、目录和浏览器存档都会保留。",games.len())})}</p><Show when=move ||!error.get().is_empty()><p class="form-error" role="alert">{move ||error.get()}</p></Show><footer><button type="button" class="secondary" disabled=move ||busy.get() on:click=move |_|close_delete.run(())>"取消"</button><button type="button" class="danger" disabled=move ||busy.get() on:click=move |_|remove.run(())>{move ||if busy.get(){"正在移除…"}else{"移除条目"}}</button></footer></section></DialogBackdrop></Show>
        <Show when=move ||resetting.get().is_some()><DialogBackdrop on_close=close_reset><section class="modal game-remove-dialog" role="dialog" aria-modal="true" aria-label="重置游戏进度"><header><h2>"重置游戏进度"</h2><button type="button" disabled=move ||busy.get() aria-label="关闭" on:click=move |_|close_reset.run(())>{icons::x()}</button></header><p>{move ||resetting.get().map(|g|format!("确定重置「{}」的游戏进度？",g.name))}</p><p>"此操作将永久删除此游戏的全部手动存档、自动存档、快速存档和游戏进度，包括云端及此浏览器中的存档，且无法恢复。正在运行的游戏将重新启动。"</p><Show when=move ||!error.get().is_empty()><p class="form-error" role="alert">{move ||error.get()}</p></Show><footer><button type="button" class="secondary" disabled=move ||busy.get() on:click=move |_|close_reset.run(())>"取消"</button><button type="button" class="danger" disabled=move ||busy.get() on:click=move |_|reset_progress.run(())>{move ||if busy.get(){"正在重置…"}else{"确认重置"}}</button></footer></section></DialogBackdrop></Show>
    }
}

#[component]
fn GameSelectionToolbar(
    games: RwSignal<Vec<Game>>,
    selection: crate::components::selection::SelectionMode,
    editor: RwSignal<Option<Option<Game>>>,
    resetting: RwSignal<Option<Game>>,
    deleting: RwSignal<Option<Vec<Game>>>,
    picture_settings: Callback<Game>,
) -> impl IntoView {
    let selected = move || {
        let ids = selection.ids.get();
        games
            .get()
            .into_iter()
            .filter(|game| ids.contains(&game.id))
            .collect::<Vec<_>>()
    };
    let single = move || {
        let mut values = selected().into_iter();
        let game = values.next();
        game.filter(|_| values.next().is_none())
    };
    view! {
        <div class="selection-toolbar game-selection-toolbar" role="toolbar" aria-label="所选游戏操作">
            <button class="selection-close" type="button" aria-label="取消" on:click=move |_|selection.exit()>"取消"</button>
            <span class="selection-summary"><b>{move || format!("已选择 {} 项", selected().len())}</b></span>
            <div class="selection-action-groups"><div class="selection-actions">
                <button type="button" on:click=move |_| {
                    let ids = games.get_untracked().into_iter().map(|game| game.id).collect::<Vec<_>>();
                    if ids.iter().all(|id| selection.ids.get_untracked().contains(id)) { selection.clear(); } else { selection.ids.update(|selected| selected.extend(ids)); }
                }>{"全选"}</button>
                <Show when=move ||single().is_some() fallback=|| ()>
                    {move || single().map(|game| view! {
                        <button type="button" on:click={let game=game.clone(); move |_| { selection.exit(); editor.set(Some(Some(game.clone()))); }}>{"编辑游戏"}</button>
                        <button type="button" on:click={let game=game.clone(); move |_| { selection.exit(); picture_settings.run(game.clone()); }}>{"画质设置"}</button>
                    })}
                </Show>
                <ActionMenu label="游戏更多操作".to_owned() icon=MenuIcon::More text=Signal::derive(|| "更多".to_owned())>
                    <Show when=move ||single().is_some() fallback=|| ()>
                        {move || single().map(|game| view! {
                            <button type="button" class="danger" data-close-menu="true" on:click=move |_| { selection.exit(); resetting.set(Some(game.clone())); }>{"重置游戏进度"}</button>
                        })}
                    </Show>
                    <button type="button" class="danger" data-close-menu="true" on:click=move |_| {
                        let games = selected();
                        if !games.is_empty() { selection.exit(); deleting.set(Some(games)); }
                    }>{"移除游戏"}</button>
                </ActionMenu>
            </div></div>
        </div>
    }
}

#[component]
fn GamePictureSettings(game: Game, on_close: Callback<()>) -> impl IntoView {
    let key = format!("revaro:luneri:picture:v1:{}", game.id);
    let mut mode_value = "original".to_owned();
    let mut quality_value = "balanced".to_owned();
    if let Some(storage) =
        web_sys::window().and_then(|window| window.local_storage().ok().flatten())
        && let Ok(Some(raw)) = storage.get_item(&key)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        mode_value = value
            .get("mode")
            .and_then(|value| value.as_str())
            .unwrap_or("original")
            .to_owned();
        quality_value = value
            .get("quality")
            .and_then(|value| value.as_str())
            .unwrap_or("balanced")
            .to_owned();
    }
    if !matches!(mode_value.as_str(), "original" | "cunny" | "lanczos") {
        mode_value = "original".to_owned();
    }
    if !matches!(quality_value.as_str(), "balanced" | "high") {
        quality_value = "balanced".to_owned();
    }
    let mode = RwSignal::new(mode_value);
    let quality = RwSignal::new(quality_value);
    let save = move || {
        let value =
            serde_json::json!({"mode": mode.get_untracked(), "quality": quality.get_untracked()});
        if let Some(storage) =
            web_sys::window().and_then(|window| window.local_storage().ok().flatten())
        {
            let _ = storage.set_item(&key, &value.to_string());
        }
        on_close.run(());
    };
    view! {
        <DialogBackdrop on_close=on_close>
            <section class="modal game-picture-settings" role="dialog" aria-modal="true" aria-label="画质设置">
                <header><h2>"画质设置"</h2><button type="button" aria-label="关闭" on:click=move |_|on_close.run(())>{icons::x()}</button></header>
                <p>{game.name}</p>
                <label>"缩放算法"
                    <select aria-label="缩放算法" prop:value=move ||mode.get() on:change=move |event|mode.set(event_target_value(&event))>
                        <option value="original">"原画"</option><option value="cunny">"CuNNy2"</option><option value="lanczos">"Lanczos"</option>
                    </select>
                </label>
                <label>"CuNNy2 质量"
                    <select aria-label="CuNNy2 质量" disabled=move ||mode.get() != "cunny" prop:value=move ||quality.get() on:change=move |event|quality.set(event_target_value(&event))>
                        <option value="balanced">"均衡 · fast-NVL"</option><option value="high">"高画质 · 4x16-NVL"</option>
                    </select>
                </label>
                <footer><button type="button" class="secondary" on:click=move |_|on_close.run(())>"取消"</button><button type="button" class="primary" on:click=move |_|save()>"保存"</button></footer>
            </section>
        </DialogBackdrop>
    }
}

#[component]
fn GameEditor(
    game: Option<Game>,
    on_close: Callback<()>,
    on_saved: Callback<()>,
    on_unauthorized: Callback<()>,
) -> impl IntoView {
    let id = StoredValue::new(game.as_ref().map(|g| g.id.clone()));
    let name = RwSignal::new(game.as_ref().map(|g| g.name.clone()).unwrap_or_default());
    let source_id = RwSignal::new(game.as_ref().map(|g| g.file_id.clone()).unwrap_or_default());
    let source_name = RwSignal::new(
        game.as_ref()
            .map(|g| g.source_name.clone())
            .unwrap_or_default(),
    );
    let engine = RwSignal::new(
        game.as_ref()
            .map(|g| g.engine.clone())
            .unwrap_or_else(|| "kirikiri2".to_owned()),
    );
    let entry = RwSignal::new(game.as_ref().map(|g| g.entry.clone()).unwrap_or_default());
    let config = RwSignal::new(
        game.as_ref()
            .and_then(|g| g.key_config.clone())
            .unwrap_or_default(),
    );
    let entries = RwSignal::new(Vec::<String>::new());
    let cover = RwSignal::new(None::<String>);
    let cover_preview = RwSignal::new(
        game.as_ref()
            .filter(|g| g.has_cover)
            .map(|g| format!("/api/library/games/{}/cover", g.id))
            .unwrap_or_default(),
    );
    let reset_cover = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let inspecting = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let picker = RwSignal::new(game.is_none());
    let folder = RwSignal::new(revaro_core::ids::ROOT_ID.to_owned());
    let trail = RwSignal::new(Vec::<(String, String)>::new());
    let files = RwSignal::new(Vec::<File>::new());
    let folder_loading = RwSignal::new(false);
    let request_generation = RwSignal::new(0_u64);
    let feedback = Callback::new(move |e: api::RequestError| {
        if e.is_unauthorized() {
            on_unauthorized.run(());
        } else {
            error.set(e.message);
        }
    });
    let close = Callback::new(move |()| {
        if !busy.get_untracked() {
            on_close.run(());
        }
    });
    Effect::new(move |_| {
        let current = folder.get();
        if !picker.get() {
            return;
        }
        folder_loading.set(true);
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            match api::files::fetch_child_items(&current).await {
                Ok(list) => {
                    files.set(
                        list.into_iter()
                            .filter(|f| {
                                f.kind == FileKind::Directory
                                    || f.name.to_ascii_lowercase().ends_with(".zip")
                                    || f.name.to_ascii_lowercase().ends_with(".7z")
                            })
                            .collect(),
                    );
                }
                Err(e) => feedback.run(e),
            }
            folder_loading.set(false);
        });
    });
    let select = Callback::new(move |selected: String| {
        if busy.get_untracked() {
            return;
        }
        request_generation.update(|g| *g += 1);
        let generation = request_generation.get_untracked();
        inspecting.set(true);
        error.set(String::new());
        entries.set(Vec::new());
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            let result = api::luneri::inspect_game_source(&selected).await;
            if generation != request_generation.get_untracked() {
                return;
            }
            match result {
                Ok(info) => {
                    if info.entries.is_empty() {
                        error.set("未找到可用入口。Kirikiri2 需要 .xp3，Siglus 需要根目录的 Scene.pck 或 Scene.chs，BGI 需要 system.arc。".to_owned());
                    }
                    let changed = source_id.get_untracked() != selected;
                    if changed {
                        cover.set(None);
                        cover_preview.set(String::new());
                        reset_cover.set(true);
                    }
                    source_id.set(selected);
                    source_name.set(info.name.clone());
                    if name.get_untracked().is_empty() {
                        name.set(
                            info.name
                                .strip_suffix(".zip")
                                .or_else(|| info.name.strip_suffix(".ZIP"))
                                .unwrap_or(&info.name)
                                .to_owned(),
                        );
                    }
                    if !info.entries.contains(&entry.get_untracked()) {
                        let first = info.entries.first().cloned().unwrap_or_default();
                        engine.set(
                            revaro_core::luneri::engines::ENGINES
                                .iter()
                                .find(|adapter| adapter.accepts(&first))
                                .map_or("kirikiri2", |adapter| adapter.id)
                                .to_owned(),
                        );
                        entry.set(first);
                    }
                    entries.set(info.entries);
                    picker.set(false);
                }
                Err(e) => feedback.run(e),
            }
            inspecting.set(false);
        });
    });
    if !source_id.get_untracked().is_empty() {
        select.run(source_id.get_untracked());
    }
    let upload_cover = Callback::new(move |file: web_sys::File| {
        if file.size() > 8.0 * 1024.0 * 1024.0 {
            error.set("封面最大 8 MiB".to_owned());
            return;
        }
        busy.set(true);
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            match browser::read_file_data_url(&file).await {
                Ok(data) => {
                    cover_preview.set(data.clone());
                    cover.set(Some(data));
                    reset_cover.set(false);
                }
                Err(_) => error.set("封面读取失败，请重试".to_owned()),
            }
            busy.set(false);
        });
    });
    let save = Callback::new(move |()| {
        if busy.get_untracked() || inspecting.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        let input = SaveGame {
            name: name.get_untracked(),
            file_id: source_id.get_untracked(),
            engine: engine.get_untracked(),
            entry: entry.get_untracked(),
            key_config: (engine.get_untracked() == "siglus").then(|| config.get_untracked()),
            cover: cover.get_untracked(),
            reset_cover: reset_cover.get_untracked(),
        };
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            let key = id.get_value();
            match api::luneri::save_game(key.as_deref(), &input).await {
                Ok(_) => on_saved.run(()),
                Err(e) => feedback.run(e),
            }
            busy.set(false);
        });
    });
    view! {
        <DialogBackdrop on_close=close><section class="modal game-editor" role="dialog" aria-modal="true" aria-labelledby="game-editor-title">
            <header><h2 id="game-editor-title">{if game.is_some(){"编辑游戏"}else{"添加游戏"}}</h2><button type="button" disabled=move ||busy.get() aria-label="关闭游戏编辑" on:click=move |_|close.run(())>{icons::x()}</button></header>
            <form on:submit=move |event|{event.prevent_default();save.run(());}>
                <div class="game-editor-content">
                    <label>"游戏名称"<input aria-label="游戏名称" required maxlength="80" disabled=move ||busy.get() prop:value=move ||name.get() on:input=move |e|name.set(event_target_value(&e)) /></label>
                    <div class="game-source-heading"><strong>"游戏源文件"</strong><button type="button" class="secondary" disabled=move ||busy.get() on:click=move |_|picker.update(|v|*v = !*v)>"选择 ZIP / 7z / 目录"</button></div>
                    <p class="game-source-name">{move ||if source_name.get().is_empty(){"从现有文件中选择，无需再次上传。".to_owned()}else{source_name.get()}}</p>
                    <Show when=move ||picker.get()><div class="game-source-picker"><div class="game-source-path"><button type="button" disabled=move ||trail.get().is_empty() ||inspecting.get() on:click=move |_|{let mut path=trail.get_untracked();path.pop();folder.set(path.last().map(|(id,_)|id.clone()).unwrap_or_else(||revaro_core::ids::ROOT_ID.to_owned()));trail.set(path);}>{icons::arrow_left()}"上一级"</button><span>{move ||format!("文件 / {}",trail.get().iter().map(|(_,n)|n.as_str()).collect::<Vec<_>>().join(" / "))}</span></div>
                        <Show when=move ||!trail.get().is_empty()><button class="secondary game-select-directory" type="button" disabled=move ||inspecting.get() on:click=move |_|select.run(folder.get_untracked())>"关联当前游戏目录"</button></Show>
                        <Show when=move ||folder_loading.get()><p>"正在读取文件…"</p></Show>
                        <For each=move ||files.get() key=|f|f.id.clone() children=move |file| {let directory=file.kind==FileKind::Directory;view!{<button class="game-source-file" type="button" disabled=move ||inspecting.get() on:click=move |_|{if directory {trail.update(|p|p.push((file.id.clone(),file.name.clone())));folder.set(file.id.clone());}else{select.run(file.id.clone());}}>{if directory{icons::folder().into_any()}else{icons::book_open().into_any()}}<span>{file.name.clone()}</span><small>{if directory{"打开目录"}else{"关联封包"}}</small></button>}} />
                        <Show when=move ||!folder_loading.get() && files.get().is_empty()><p>"此目录中没有 ZIP、7z 或子目录。"</p></Show>
                    </div></Show>
                    <Show when=move ||inspecting.get()><p class="game-source-name" role="status">"正在识别游戏入口…"</p></Show>
                    <div class="game-engine-fields"><label>"游戏引擎"<select aria-label="游戏引擎" disabled=move ||busy.get() prop:value=move ||engine.get() on:change=move |e|{engine.set(event_target_value(&e));let first=entries.get_untracked().into_iter().find(|p|revaro_core::luneri::engines::find(&engine.get_untracked()).is_some_and(|adapter|adapter.accepts(p))).unwrap_or_default();entry.set(first);} ><For each=||revaro_core::luneri::engines::ENGINES.iter().copied() key=|adapter|adapter.id children=|adapter|view!{<option value=adapter.id>{adapter.label}</option>} /></select></label><label>"启动入口"<select aria-label="启动入口" required disabled=move ||busy.get() prop:value=move ||entry.get() on:change=move |e|entry.set(event_target_value(&e))><option value="">"选择游戏入口"</option><For each=move || { entries.get().into_iter().filter(|p|revaro_core::luneri::engines::find(&engine.get()).is_some_and(|adapter|adapter.accepts(p))).collect::<Vec<_>>() } key=|p|p.clone() children=move |p|{let selected=p.clone();view!{<option value=p.clone() selected=move ||entry.get()==selected>{p.clone()}</option>}} /></select></label></div>
                    <Show when=move ||revaro_core::luneri::engines::find(&engine.get()).is_some_and(|adapter|adapter.key_config)><label>"key.toml（可选）"<textarea aria-label="Siglus key.toml" maxlength="16384" rows="3" prop:value=move ||config.get() on:input=move |e|config.set(event_target_value(&e))></textarea></label></Show>
                    <div class="game-cover-field"><div class="game-cover-sample">{move ||if cover_preview.get().is_empty(){view!{<span>{icons::image()}</span>}.into_any()}else{view!{<img src=move ||cover_preview.get() alt="游戏封面预览" />}.into_any()}}</div><div><strong>"游戏封面"</strong><p>"优先使用游戏自带图片，也可上传 JPEG / PNG，最大 8 MiB。"</p><input aria-label="上传游戏封面" type="file" accept="image/jpeg,image/png" disabled=move ||busy.get() on:change=move |e|{if let Some(input)=e.target().and_then(|t|t.dyn_into::<web_sys::HtmlInputElement>().ok()) && let Some(file)=input.files().and_then(|f|f.get(0)){upload_cover.run(file);input.set_value("");}} /><button class="game-reset-cover" type="button" disabled=move ||busy.get() on:click=move |_|{cover.set(None);cover_preview.set(String::new());reset_cover.set(true);}>"重新提取游戏封面"</button></div></div>
                    <Show when=move ||!error.get().is_empty()><p class="form-error" role="alert">{move ||error.get()}</p></Show>
                </div>
                <footer><button type="button" class="secondary" disabled=move ||busy.get() on:click=move |_|close.run(())>"取消"</button><button type="submit" class="primary" disabled=move ||busy.get() ||inspecting.get() ||name.get().trim().is_empty() ||source_id.get().is_empty() ||entry.get().is_empty()>{move ||if busy.get(){"正在保存…"}else{"保存游戏"}}</button></footer>
            </form>
        </section></DialogBackdrop>
    }
}
