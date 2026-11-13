//! Galgame catalog, featuring responsive grid, touch long-press menu, desktop context menu,
//! and elegant visual presentation.

use crate::components::{
    dialogs::DialogBackdrop,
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
    let engine_filter = RwSignal::new("all".to_owned());
    let context_menu = RwSignal::new(None::<(Game, Option<(f64, f64)>)>);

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

    // Poll only while imported games are being prepared.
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
        let filter = engine_filter.get();
        games
            .get()
            .into_iter()
            .filter(|g| {
                if filter != "all" && g.engine != filter {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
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

    let on_card_menu = Callback::new(move |(game, pos): (Game, Option<(f64, f64)>)| {
        context_menu.set(Some((game, pos)));
    });

    let on_card_edit = Callback::new(move |game: Game| {
        editor.set(Some(Some(game)));
    });

    let on_card_reset = Callback::new(move |game: Game| {
        resetting.set(Some(game));
    });

    let on_card_delete = Callback::new(move |game: Game| {
        deleting.set(Some(vec![game]));
    });

    let all_count = Memo::new(move |_| games.get().len());
    let kiri_count = Memo::new(move |_| {
        games
            .get()
            .into_iter()
            .filter(|g| g.engine == "kirikiri2")
            .count()
    });
    let siglus_count = Memo::new(move |_| {
        games
            .get()
            .into_iter()
            .filter(|g| g.engine == "siglus")
            .count()
    });
    let bgi_count = Memo::new(move |_| {
        games
            .get()
            .into_iter()
            .filter(|g| g.engine == "bgi")
            .count()
    });
    let cs2_count = Memo::new(move |_| {
        games
            .get()
            .into_iter()
            .filter(|g| g.engine == "catsystem2")
            .count()
    });

    view! {
        <main class="library-main game-library">
            <header class="game-library-heading">
                <div class="game-heading-content">
                    <div class="game-heading-title-row">
                        <span class="game-heading-icon" aria-hidden="true">{icons::play()}</span>
                        <h1>"Galgame"</h1>
                    </div>
                    <p class="game-heading-subtitle">"在浏览器中即时运行你的视觉小说，支持免解压串流与云存档。"</p>
                </div>
                <div class="game-heading-actions">
                    <button type="button" class="primary game-add-btn" on:click=move |_| editor.set(Some(None))>
                        {icons::plus()}
                        <span>"添加游戏"</span>
                    </button>
                </div>
            </header>

            <div class="game-toolbar">
                <div class="game-filter-pills" role="tablist" aria-label="游戏引擎筛选">
                    <button
                        type="button"
                        role="tab"
                        class="game-pill-btn"
                        class:active=move || engine_filter.get() == "all"
                        aria-selected=move || engine_filter.get() == "all"
                        on:click=move |_| engine_filter.set("all".to_owned())>
                        <span>"全部"</span>
                        <span class="pill-badge">{move || all_count.get()}</span>
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="game-pill-btn"
                        class:active=move || engine_filter.get() == "kirikiri2"
                        aria-selected=move || engine_filter.get() == "kirikiri2"
                        on:click=move |_| engine_filter.set("kirikiri2".to_owned())>
                        <span>"Kirikiri2"</span>
                        <Show when=move || kiri_count.get() != 0>
                            <span class="pill-badge">{move || kiri_count.get()}</span>
                        </Show>
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="game-pill-btn"
                        class:active=move || engine_filter.get() == "siglus"
                        aria-selected=move || engine_filter.get() == "siglus"
                        on:click=move |_| engine_filter.set("siglus".to_owned())>
                        <span>"Siglus"</span>
                        <Show when=move || siglus_count.get() != 0>
                            <span class="pill-badge">{move || siglus_count.get()}</span>
                        </Show>
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="game-pill-btn"
                        class:active=move || engine_filter.get() == "bgi"
                        aria-selected=move || engine_filter.get() == "bgi"
                        on:click=move |_| engine_filter.set("bgi".to_owned())>
                        <span>"BGI"</span>
                        <Show when=move || bgi_count.get() != 0>
                            <span class="pill-badge">{move || bgi_count.get()}</span>
                        </Show>
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="game-pill-btn"
                        class:active=move || engine_filter.get() == "catsystem2"
                        aria-selected=move || engine_filter.get() == "catsystem2"
                        on:click=move |_| engine_filter.set("catsystem2".to_owned())>
                        <span>"CatSystem2"</span>
                        <Show when=move || cs2_count.get() != 0>
                            <span class="pill-badge">{move || cs2_count.get()}</span>
                        </Show>
                    </button>
                </div>
                <div class="game-toolbar-meta">
                    <span class="game-hint-pill">"长按卡片或右键唤出菜单"</span>
                </div>
            </div>

            <Show when=move || !error.get().is_empty()>
                <div class="library-error" role="alert">
                    <span>{move || error.get()}</span>
                    <button type="button" on:click=move |_| revision.update(|r| *r += 1)>"重试"</button>
                </div>
            </Show>

            <Show when=move || selection.enabled.get() && !selection.ids.get().is_empty() fallback=|| ()>
                <GameSelectionToolbar
                    games=games
                    selection=selection
                    editor=editor
                    resetting=resetting
                    deleting=deleting
                    picture_settings=open_picture_settings.clone()
                />
            </Show>

            <Show
                when=move || loading.get()
                fallback=move || view! {
                    <Show
                        when=move || visible.get().is_empty()
                        fallback=move || view! {
                            <div class="library-grid game-grid" class:selection-mode=move || selection.enabled.get()>
                                <For
                                    each=move || visible.get()
                                    key=|g| (g.id.clone(), g.updated_at.clone(), g.runtime_status.clone(), g.runtime_completed)
                                    children={
                                        let selection = selection;
                                        let on_menu = on_card_menu.clone();
                                        let on_edit = on_card_edit.clone();
                                        let on_pic = open_picture_settings.clone();
                                        move |game| {
                                            view! {
                                                <GameCardItem
                                                    game=game
                                                    selection=selection
                                                    on_open_menu=on_menu.clone()
                                                    on_edit=on_edit.clone()
                                                    on_picture_settings=on_pic.clone()
                                                />
                                            }
                                        }
                                    }
                                />
                            </div>
                        }>
                        <div class="game-empty-state">
                            <div class="game-empty-icon" aria-hidden="true">
                                {icons::play()}
                            </div>
                            <h3>
                                {move || if query.get().trim().is_empty() {
                                    if engine_filter.get() == "all" {
                                        "暂无收藏的 Galgame"
                                    } else {
                                        "当前分类下暂无游戏"
                                    }
                                } else {
                                    "未找到匹配的游戏"
                                }}
                            </h3>
                            <p>
                                {move || if query.get().trim().is_empty() {
                                    "从网盘已有 ZIP、7z 封包或游戏目录中直接关联，无需重复上传。"
                                } else {
                                    "尝试搜索游戏名称、入口文件或更换引擎分类。"
                                }}
                            </p>
                            <button type="button" class="primary game-empty-add-btn" on:click=move |_| editor.set(Some(None))>
                                {icons::plus()}
                                <span>"添加第一款游戏"</span>
                            </button>
                        </div>
                    </Show>
                }>
                <div class="library-loading">
                    <div class="spinner"></div>
                    <p>"正在读取游戏收藏…"</p>
                </div>
            </Show>
        </main>

        // Context Menu & Long-press Action Sheet
        <Show when=move || context_menu.get().is_some()>
            {move || context_menu.get().map(|(game, pos)| {
                view! {
                    <GameContextMenu
                        game=game
                        position=pos
                        on_close=Callback::new(move |()| context_menu.set(None))
                        on_edit=on_card_edit.clone()
                        on_picture_settings=open_picture_settings.clone()
                        on_reset=on_card_reset.clone()
                        on_delete=on_card_delete.clone()
                    />
                }
            })}
        </Show>

        // Modals
        <Show when=move || editor.get().is_some()>
            {move || editor.get().map(|game| {
                view! {
                    <GameEditor
                        game=game
                        on_close=Callback::new(move |()| editor.set(None))
                        on_saved=saved
                        on_unauthorized=on_unauthorized
                    />
                }
            })}
        </Show>

        <Show when=move || picture_settings.get().is_some()>
            {move || picture_settings.get().map(|game| {
                view! {
                    <GamePictureSettings
                        game=game
                        on_close=close_picture_settings.clone()
                    />
                }
            })}
        </Show>

        <Show when=move || deleting.get().is_some()>
            <DialogBackdrop on_close=close_delete>
                <section class="modal app-dialog game-delete-dialog" role="dialog" aria-modal="true" aria-label="移除游戏">
                    <div class="dialog-icon danger" aria-hidden="true">{icons::trash()}</div>
                    <div class="dialog-copy">
                        <h2>"移除游戏"</h2>
                        <p>
                            {move || deleting.get().map(|games| {
                                if games.len() == 1 {
                                    format!("确定将「{}」从游戏库移除？\n原始 ZIP、目录与浏览器云存档均会完整保留。", games[0].name)
                                } else {
                                    format!("确定将 {} 个游戏从游戏库移除？\n原始数据与云存档均会保留。", games.len())
                                }
                            })}
                        </p>
                    </div>
                    <Show when=move || !error.get().is_empty()>
                        <p class="form-error action-dialog-error" role="alert">{move || error.get()}</p>
                    </Show>
                    <footer>
                        <button type="button" class="secondary" disabled=move || busy.get() on:click=move |_| close_delete.run(())>
                            "取消"
                        </button>
                        <button type="button" class="dialog-confirm danger" disabled=move || busy.get() on:click=move |_| remove.run(())>
                            {move || if busy.get() { "正在移除…" } else { "确认移除" }}
                        </button>
                    </footer>
                </section>
            </DialogBackdrop>
        </Show>

        <Show when=move || resetting.get().is_some()>
            <DialogBackdrop on_close=close_reset>
                <section class="modal app-dialog game-reset-dialog" role="dialog" aria-modal="true" aria-label="重置游戏进度">
                    <div class="dialog-icon danger" aria-hidden="true">{icons::rotate_ccw()}</div>
                    <div class="dialog-copy">
                        <h2>"重置游戏进度"</h2>
                        <p>
                            {move || resetting.get().map(|g| format!("确定重置「{}」的游戏进度？\n此操作将永久清空此游戏的手动存档、自动存档及云端同步记录，无法撤销。", g.name))}
                        </p>
                    </div>
                    <Show when=move || !error.get().is_empty()>
                        <p class="form-error action-dialog-error" role="alert">{move || error.get()}</p>
                    </Show>
                    <footer>
                        <button type="button" class="secondary" disabled=move || busy.get() on:click=move |_| close_reset.run(())>
                            "取消"
                        </button>
                        <button type="button" class="dialog-confirm danger" disabled=move || busy.get() on:click=move |_| reset_progress.run(())>
                            {move || if busy.get() { "正在重置…" } else { "重置全部进度" }}
                        </button>
                    </footer>
                </section>
            </DialogBackdrop>
        </Show>
    }
}

/// A single Galgame card with refined visual hierarchy, hover play button,
/// touch long-press detection, and desktop contextmenu.
#[component]
fn GameCardItem(
    game: Game,
    selection: crate::components::selection::SelectionMode,
    on_open_menu: Callback<(Game, Option<(f64, f64)>)>,
    on_edit: Callback<Game>,
    on_picture_settings: Callback<Game>,
) -> impl IntoView {
    let _ = on_edit;
    let _ = on_picture_settings;

    let game_id = game.id.clone();
    let card_game_id = game_id.clone();
    let selected_id = game_id.clone();
    let card_selected_id = game_id.clone();
    let cover_id = game.id.clone();
    let cover_version = game.updated_at.clone();
    let name = game.name.clone();
    let card_name = name.clone();
    let launch_label = format!("启动 {}", name);

    let engine_label = revaro_core::luneri::engines::find(&game.engine)
        .map_or(game.engine.as_str(), |adapter| adapter.label)
        .to_owned();

    let source_kind = if !game.available {
        "不可用"
    } else if game.source_name.ends_with(".rvgame") {
        "运行包"
    } else if game.directory {
        "目录"
    } else {
        "封包"
    };

    let is_processing = matches!(
        game.runtime_status.as_deref(),
        Some("processing" | "queued")
    );
    let is_ready = matches!(game.runtime_status.as_deref(), Some("ready"));
    let is_failed = matches!(game.runtime_status.as_deref(), Some("failed"));

    let runtime_error = game.runtime_error.clone().unwrap_or_default();
    let has_runtime_error = !runtime_error.is_empty();

    let is_selected = Memo::new(move |_| selection.ids.with(|ids| ids.contains(&selected_id)));

    // Long press & context menu gesture state
    let is_pressing = RwSignal::new(false);
    let press_fired = StoredValue::new(false);
    let press_timer = StoredValue::new(None::<leptos::leptos_dom::helpers::TimeoutHandle>);
    let press_origin = StoredValue::new(None::<(f64, f64, i32)>);

    let card_game_for_press = game.clone();
    let on_menu_for_press = on_open_menu.clone();

    let handle_pointer_down = move |ev: web_sys::PointerEvent| {
        if !ev.is_primary() || ev.button() != 0 {
            return;
        }
        if selection.enabled.get_untracked() {
            return;
        }
        let x = ev.client_x() as f64;
        let y = ev.client_y() as f64;
        let pid = ev.pointer_id();
        press_origin.set_value(Some((x, y, pid)));
        is_pressing.set(true);
        press_fired.set_value(false);

        if let Some(h) = press_timer.get_value() {
            h.clear();
        }

        let g = card_game_for_press.clone();
        let menu_cb = on_menu_for_press.clone();
        let handle = leptos::leptos_dom::helpers::set_timeout_with_handle(
            move || {
                if is_pressing.get_untracked() {
                    press_fired.set_value(true);
                    is_pressing.set(false);
                    if let Some(win) = web_sys::window() {
                        let _ = win.navigator().vibrate_with_duration(25);
                    }
                    menu_cb.run((g, None));
                }
            },
            std::time::Duration::from_millis(450),
        );
        if let Ok(h) = handle {
            press_timer.set_value(Some(h));
        }
    };

    let handle_pointer_move = move |ev: web_sys::PointerEvent| {
        if let Some((sx, sy, pid)) = press_origin.get_value() {
            if pid == ev.pointer_id() {
                let dx = (ev.client_x() as f64 - sx).abs();
                let dy = (ev.client_y() as f64 - sy).abs();
                if dx > 9.0 || dy > 9.0 {
                    if let Some(h) = press_timer.get_value() {
                        h.clear();
                        press_timer.set_value(None);
                    }
                    is_pressing.set(false);
                }
            }
        }
    };

    let cancel_press = move |_ev: web_sys::PointerEvent| {
        if let Some(h) = press_timer.get_value() {
            h.clear();
            press_timer.set_value(None);
        }
        is_pressing.set(false);
    };

    let card_game_for_ctx = game.clone();
    let on_menu_for_ctx = on_open_menu.clone();
    let handle_context_menu = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        ev.stop_propagation();
        if let Some(h) = press_timer.get_value() {
            h.clear();
            press_timer.set_value(None);
        }
        is_pressing.set(false);
        let x = ev.client_x() as f64;
        let y = ev.client_y() as f64;
        on_menu_for_ctx.run((card_game_ctx_clone(&card_game_for_ctx), Some((x, y))));
    };

    let card_game_for_more = game.clone();
    let on_menu_for_more = on_open_menu.clone();
    let handle_more_click = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        ev.stop_propagation();
        on_menu_for_more.run((card_game_ctx_clone(&card_game_for_more), None));
    };

    let card_game_id_click = card_game_id.clone();
    let handle_link_click = move |ev: web_sys::MouseEvent| {
        if press_fired.get_value() {
            ev.prevent_default();
            ev.stop_propagation();
            press_fired.set_value(false);
            return;
        }
        if selection.enabled.get_untracked() {
            ev.prevent_default();
            ev.stop_propagation();
            selection.toggle(&card_game_id_click);
        }
    };

    let play_url = format!("/p/{}", game.short_id);

    view! {
        <article
            class="library-card game-card"
            class:selected=move || is_selected.get()
            class:is-pressing=move || is_pressing.get()
            data-selection-ids=serde_json::to_string(&vec![game_id.clone()]).unwrap_or_default()
            on:click=move |event| selection.toggle_from_card_background(event, &card_selected_id)
            on:pointerdown=handle_pointer_down
            on:pointermove=handle_pointer_move
            on:pointerup=cancel_press
            on:pointercancel=cancel_press
            on:contextmenu=handle_context_menu>

            <SelectionCheckbox id=game_id.clone() name=game.name.clone() selection=selection />

            <div class="game-badge-layer" aria-hidden="true">
                <span class="game-engine-badge">{engine_label.clone()}</span>
                <Show when=move || is_processing>
                    <span class="game-status-badge processing" title="预处理中">
                        <span class="badge-dot pulse"></span>
                        <small>
                            {game.runtime_total.map(|tot| format!("{}/{}", game.runtime_completed.unwrap_or(0), tot)).unwrap_or_else(|| "处理中".to_owned())}
                        </small>
                    </span>
                </Show>
                <Show when=move || is_ready>
                    <span class="game-status-badge ready" title="运行资源就绪">
                        <span class="badge-dot"></span>
                        <small>"就绪"</small>
                    </span>
                </Show>
                <Show when=move || is_failed>
                    <span class="game-status-badge failed" title="预处理未完成，使用原生提取">
                        <small>"原包"</small>
                    </span>
                </Show>
            </div>

            <button
                type="button"
                class="game-card-more-btn"
                aria-label=format!("{} 更多选项", name)
                title="更多操作"
                on:click=handle_more_click>
                {icons::more_horizontal()}
            </button>

            <a
                class="library-card-open game-card-link"
                href=play_url
                target="_blank"
                rel="noopener noreferrer"
                aria-label=launch_label
                on:click=handle_link_click>
                <div class="game-card-cover-wrap">
                    {if game.has_cover {
                        view! {
                            <img
                                class="game-cover"
                                src=format!("/api/library/games/{cover_id}/cover?v={}", js_sys::encode_uri_component(&cover_version))
                                alt=format!("{} 封面", card_name)
                                loading="lazy"
                            />
                        }.into_any()
                    } else {
                        view! {
                            <div class="game-cover-placeholder">
                                <span class="placeholder-icon">{icons::play()}</span>
                                <span class="placeholder-title">{card_name.clone()}</span>
                                <small class="placeholder-engine">{engine_label.clone()}</small>
                            </div>
                        }.into_any()
                    }}

                    <div class="game-cover-overlay">
                        <div class="game-play-button">
                            {icons::play()}
                            <span>"开始游戏"</span>
                        </div>
                    </div>

                    <div class="game-card-caption">
                        <strong class="game-title" title=card_name.clone()>{card_name.clone()}</strong>
                        <div class="game-meta-row">
                            <span class="game-meta-engine">{engine_label}</span>
                            <span class="game-meta-sep">"·"</span>
                            <span class="game-meta-source">{source_kind}</span>
                        </div>
                    </div>
                </div>
            </a>

            <Show when=move || has_runtime_error>
                <p class="game-card-error" role="alert" title=runtime_error.clone()>
                    {icons::circle_alert()}
                    <span>{runtime_error.clone()}</span>
                </p>
            </Show>
        </article>
    }
}

fn card_game_ctx_clone(game: &Game) -> Game {
    game.clone()
}

/// Unified Long-press Action Sheet (mobile) and Context Menu (desktop).
#[component]
fn GameContextMenu(
    game: Game,
    position: Option<(f64, f64)>,
    on_close: Callback<()>,
    on_edit: Callback<Game>,
    on_picture_settings: Callback<Game>,
    on_reset: Callback<Game>,
    on_delete: Callback<Game>,
) -> impl IntoView {
    let is_desktop_popover = position.is_some();
    let play_url = format!("/p/{}", game.short_id);

    let style = if let Some((x, y)) = position {
        // Prevent overflowing viewport
        format!(
            "left: min({:.0}px, calc(100vw - 220px)); top: min({:.0}px, calc(100dvh - 270px));",
            x.max(10.0),
            y.max(10.0)
        )
    } else {
        String::new()
    };

    let on_play_click = {
        let on_close = on_close.clone();
        move |_: web_sys::MouseEvent| {
            on_close.run(());
        }
    };

    let on_pic_click = {
        let game = game.clone();
        let on_pic = on_picture_settings.clone();
        let on_close = on_close.clone();
        move |_| {
            on_pic.run(game.clone());
            on_close.run(());
        }
    };

    let on_edit_click = {
        let game = game.clone();
        let on_edit = on_edit.clone();
        let on_close = on_close.clone();
        move |_| {
            on_edit.run(game.clone());
            on_close.run(());
        }
    };

    let on_reset_click = {
        let game = game.clone();
        let on_reset = on_reset.clone();
        let on_close = on_close.clone();
        move |_| {
            on_reset.run(game.clone());
            on_close.run(());
        }
    };

    let on_delete_click = {
        let game = game.clone();
        let on_delete = on_delete.clone();
        let on_close = on_close.clone();
        move |_| {
            on_delete.run(game.clone());
            on_close.run(());
        }
    };

    // Close on Escape key
    let close_cb = on_close.clone();
    Effect::new(move |_| {
        let close = close_cb.clone();
        let handler =
            window_event_listener(leptos::ev::keydown, move |ev: web_sys::KeyboardEvent| {
                if ev.key() == "Escape" {
                    close.run(());
                }
            });
        on_cleanup(move || drop(handler));
    });

    view! {
        <div class="game-menu-backdrop" on:click=move |_| on_close.run(())>
            <div
                class="game-menu-container"
                class:desktop-popover=is_desktop_popover
                class:mobile-sheet=!is_desktop_popover
                style=style
                on:click=move |e| e.stop_propagation()>

                <Show when=move || !is_desktop_popover>
                    <div class="sheet-grip" aria-hidden="true"></div>
                </Show>

                <div class="game-menu-header">
                    <div class="game-menu-thumb">
                        {if game.has_cover {
                            view! {
                                <img
                                    src=format!("/api/library/games/{}/cover?v={}", game.id, js_sys::encode_uri_component(&game.updated_at))
                                    alt=""
                                />
                            }.into_any()
                        } else {
                            view! {
                                <div class="thumb-placeholder">{icons::play()}</div>
                            }.into_any()
                        }}
                    </div>
                    <div class="game-menu-meta">
                        <strong class="game-menu-title">{game.name.clone()}</strong>
                        <span class="game-menu-sub">
                            {format!("{} · {}", game.engine, if game.directory { "游戏目录" } else { "封包" })}
                        </span>
                    </div>
                </div>

                <div class="game-menu-list" role="menu">
                    <a
                        class="game-menu-item primary-action"
                        role="menuitem"
                        href=play_url
                        target="_blank"
                        rel="noopener noreferrer"
                        on:click=on_play_click>
                        <span class="item-icon">{icons::play()}</span>
                        <span class="item-text">"启动游戏"</span>
                        <span class="item-trailing">{icons::external_link()}</span>
                    </a>

                    <button type="button" class="game-menu-item" role="menuitem" on:click=on_pic_click>
                        <span class="item-icon">{icons::settings_2()}</span>
                        <span class="item-text">"画质设置"</span>
                    </button>

                    <button type="button" class="game-menu-item" role="menuitem" on:click=on_edit_click>
                        <span class="item-icon">{icons::pencil()}</span>
                        <span class="item-text">"编辑游戏"</span>
                    </button>

                    <div class="game-menu-separator"></div>

                    <button type="button" class="game-menu-item danger" role="menuitem" on:click=on_reset_click>
                        <span class="item-icon">{icons::rotate_ccw()}</span>
                        <span class="item-text">"重置游戏进度"</span>
                    </button>

                    <button type="button" class="game-menu-item danger" role="menuitem" on:click=on_delete_click>
                        <span class="item-icon">{icons::trash()}</span>
                        <span class="item-text">"从游戏库移除"</span>
                    </button>
                </div>

                <Show when=move || !is_desktop_popover>
                    <div class="game-menu-footer">
                        <button type="button" class="sheet-cancel-btn" on:click=move |_| on_close.run(())>
                            "取消"
                        </button>
                    </div>
                </Show>
            </div>
        </div>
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
            <button class="selection-close" type="button" aria-label="取消选择" on:click=move |_| selection.exit()>
                "取消"
            </button>
            <span class="selection-summary">
                <b>{move || format!("已选择 {} 项", selected().len())}</b>
            </span>
            <div class="selection-action-groups">
                <div class="selection-actions">
                    <button
                        type="button"
                        on:click=move |_| {
                            let ids = games.get_untracked().into_iter().map(|game| game.id).collect::<Vec<_>>();
                            if ids.iter().all(|id| selection.ids.get_untracked().contains(id)) {
                                selection.clear();
                            } else {
                                selection.ids.update(|s| s.extend(ids));
                            }
                        }>
                        {"全选"}
                    </button>
                    <Show when=move || single().is_some() fallback=|| ()>
                        {move || single().map(|game| view! {
                            <button
                                type="button"
                                on:click={
                                    let game = game.clone();
                                    move |_| {
                                        selection.exit();
                                        editor.set(Some(Some(game.clone())));
                                    }
                                }>
                                {"编辑"}
                            </button>
                            <button
                                type="button"
                                on:click={
                                    let game = game.clone();
                                    let pic = picture_settings.clone();
                                    move |_| {
                                        selection.exit();
                                        pic.run(game.clone());
                                    }
                                }>
                                {"画质"}
                            </button>
                        })}
                    </Show>
                    <ActionMenu label="游戏更多操作".to_owned() icon=MenuIcon::More text=Signal::derive(|| "更多".to_owned())>
                        <Show when=move || single().is_some() fallback=|| ()>
                            {move || single().map(|game| view! {
                                <button
                                    type="button"
                                    class="danger"
                                    data-close-menu="true"
                                    on:click=move |_| {
                                        selection.exit();
                                        resetting.set(Some(game.clone()));
                                    }>
                                    {"重置游戏进度"}
                                </button>
                            })}
                        </Show>
                        <button
                            type="button"
                            class="danger"
                            data-close-menu="true"
                            on:click=move |_| {
                                let games = selected();
                                if !games.is_empty() {
                                    selection.exit();
                                    deleting.set(Some(games));
                                }
                            }>
                            {"移除游戏"}
                        </button>
                    </ActionMenu>
                </div>
            </div>
        </div>
    }
}

#[component]
fn GamePictureSettings(game: Game, on_close: Callback<()>) -> impl IntoView {
    let key = format!("revaro:luneri:picture:v1:{}", game.id);
    let mut mode_value = "original".to_owned();
    let mut quality_value = "balanced".to_owned();

    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten())
        && let Ok(Some(raw)) = storage.get_item(&key)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        mode_value = value
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("original")
            .to_owned();
        quality_value = value
            .get("quality")
            .and_then(|v| v.as_str())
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

    let on_close_save = on_close.clone();
    let save = move || {
        let value = serde_json::json!({
            "mode": mode.get_untracked(),
            "quality": quality.get_untracked(),
        });
        if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
            let _ = storage.set_item(&key, &value.to_string());
        }
        on_close_save.run(());
    };

    view! {
        <DialogBackdrop on_close=on_close>
            <section class="modal game-picture-settings" role="dialog" aria-modal="true" aria-label="画质增强设置">
                <header class="settings-modal-header">
                    <div>
                        <h2>"画质与缩放设置"</h2>
                        <span class="settings-target-title">{game.name.clone()}</span>
                    </div>
                    <button type="button" class="settings-close-btn" aria-label="关闭" on:click=move |_| on_close.run(())>
                        {icons::x()}
                    </button>
                </header>

                <div class="settings-modal-body">
                    <div class="settings-section">
                        <label class="settings-label">"画面缩放渲染算法"</label>
                        <div class="algorithm-cards">
                            <button
                                type="button"
                                class="algorithm-card"
                                class:active=move || mode.get() == "original"
                                on:click=move |_| mode.set("original".to_owned())>
                                <div class="card-radio-dot"></div>
                                <div class="card-content">
                                    <div class="card-title">"原画直出"</div>
                                    <div class="card-desc">"保持原始分辨率像素映射，GPU 零额外功耗"</div>
                                </div>
                            </button>

                            <button
                                type="button"
                                class="algorithm-card"
                                class:active=move || mode.get() == "cunny"
                                on:click=move |_| mode.set("cunny".to_owned())>
                                <div class="card-radio-dot"></div>
                                <div class="card-content">
                                    <div class="card-title">
                                        "CuNNy2 神经网络超分"
                                        <span class="card-rec-tag">"推荐"</span>
                                    </div>
                                    <div class="card-desc">"专为二次元动漫 CG 优化的轻量卷积网络，大幅提升线条与纹理清晰度"</div>
                                </div>
                            </button>

                            <button
                                type="button"
                                class="algorithm-card"
                                class:active=move || mode.get() == "lanczos"
                                on:click=move |_| mode.set("lanczos".to_owned())>
                                <div class="card-radio-dot"></div>
                                <div class="card-content">
                                    <div class="card-title">"Lanczos 高阶滤波"</div>
                                    <div class="card-desc">"经典高阶 sinc 滤波抗锯齿插值，平滑柔和"</div>
                                </div>
                            </button>
                        </div>
                    </div>

                    <Show when=move || mode.get() == "cunny">
                        <div class="settings-section quality-section">
                            <label class="settings-label">"CuNNy2 质量档位"</label>
                            <div class="quality-selector-group">
                                <button
                                    type="button"
                                    class="quality-toggle-btn"
                                    class:active=move || quality.get() == "balanced"
                                    on:click=move |_| quality.set("balanced".to_owned())>
                                    <strong>"均衡 · fast-NVL"</strong>
                                    <small>"兼顾高帧率与锐利画质，推荐大多数设备"</small>
                                </button>
                                <button
                                    type="button"
                                    class="quality-toggle-btn"
                                    class:active=move || quality.get() == "high"
                                    on:click=move |_| quality.set("high".to_owned())>
                                    <strong>"极致 · 4x16-NVL"</strong>
                                    <small>"更深层次网络重建，画面极致细腻（需强劲 GPU）"</small>
                                </button>
                            </div>
                        </div>
                    </Show>
                </div>

                <footer class="settings-modal-footer">
                    <button type="button" class="secondary" on:click=move |_| on_close.run(())>
                        "取消"
                    </button>
                    <button type="button" class="primary" on:click=move |_| save()>
                        "保存画质配置"
                    </button>
                </footer>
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
                        error.set(
                            "未找到可用入口。Kirikiri2 需要 .xp3，Siglus 需要 Scene.pck 或 Scene.chs，BGI 需要 system.arc。"
                                .to_owned(),
                        );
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
                                .or_else(|| info.name.strip_suffix(".7z"))
                                .or_else(|| info.name.strip_suffix(".7Z"))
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
        <DialogBackdrop on_close=close>
            <section class="modal game-editor" role="dialog" aria-modal="true" aria-labelledby="game-editor-title">
                <header class="editor-header">
                    <h2 id="game-editor-title">
                        {if game.is_some() { "编辑游戏设置" } else { "添加 Galgame" }}
                    </h2>
                    <button
                        type="button"
                        class="editor-close-btn"
                        disabled=move || busy.get()
                        aria-label="关闭游戏编辑"
                        on:click=move |_| close.run(())>
                        {icons::x()}
                    </button>
                </header>

                <form on:submit=move |event| {
                    event.prevent_default();
                    save.run(());
                }>
                    <div class="game-editor-content">
                        <div class="editor-form-group">
                            <label class="editor-field-label">
                                <span>"游戏显示名称"</span>
                                <input
                                    class="editor-input"
                                    aria-label="游戏名称"
                                    required
                                    maxlength="80"
                                    disabled=move || busy.get()
                                    prop:value=move || name.get()
                                    on:input=move |e| name.set(event_target_value(&e))
                                    placeholder="输入游戏名称"
                                />
                            </label>
                        </div>

                        <div class="editor-form-group">
                            <div class="game-source-heading">
                                <label class="editor-field-label">"游戏源文件"</label>
                                <button
                                    type="button"
                                    class="secondary source-browse-btn"
                                    disabled=move || busy.get()
                                    on:click=move |_| picker.update(|v| *v = !*v)>
                                    {icons::folder()}
                                    <span>{move || if picker.get() { "收起文件浏览" } else { "选择 ZIP / 7z / 目录" }}</span>
                                </button>
                            </div>

                            <div class="selected-source-card">
                                <span class="source-icon">{icons::book_open()}</span>
                                <span class="game-source-name">
                                    {move || if source_name.get().is_empty() {
                                        "请选择网盘中已有的游戏 ZIP / 7z 封包或文件夹目录".to_owned()
                                    } else {
                                        source_name.get()
                                    }}
                                </span>
                            </div>

                            <Show when=move || picker.get()>
                                <div class="game-source-picker">
                                    <div class="game-source-path">
                                        <button
                                            type="button"
                                            class="path-back-btn"
                                            disabled=move || trail.get().is_empty() || inspecting.get()
                                            on:click=move |_| {
                                                let mut path = trail.get_untracked();
                                                path.pop();
                                                folder.set(path.last().map(|(id, _)| id.clone()).unwrap_or_else(|| revaro_core::ids::ROOT_ID.to_owned()));
                                                trail.set(path);
                                            }>
                                            {icons::arrow_left()}
                                            <span>"返回上一级"</span>
                                        </button>
                                        <span class="path-trail">
                                            {move || format!("文件 / {}", trail.get().iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(" / "))}
                                        </span>
                                    </div>

                                    <Show when=move || !trail.get().is_empty()>
                                        <button
                                            class="primary game-select-directory"
                                            type="button"
                                            disabled=move || inspecting.get()
                                            on:click=move |_| select.run(folder.get_untracked())>
                                            {icons::folder()}
                                            <span>"关联当前目录作为游戏主目录"</span>
                                        </button>
                                    </Show>

                                    <Show when=move || folder_loading.get()>
                                        <div class="picker-loading">
                                            <div class="spinner"></div>
                                            <span>"正在读取目录内容…"</span>
                                        </div>
                                    </Show>

                                    <div class="picker-file-list">
                                        <For
                                            each=move || files.get()
                                            key=|f| f.id.clone()
                                            children=move |file| {
                                                let directory = file.kind == FileKind::Directory;
                                                let fname = file.name.clone();
                                                let fid = file.id.clone();
                                                view! {
                                                    <button
                                                        class="game-source-file"
                                                        class:is-dir=directory
                                                        type="button"
                                                        disabled=move || inspecting.get()
                                                        on:click=move |_| {
                                                            if directory {
                                                                trail.update(|p| p.push((fid.clone(), fname.clone())));
                                                                folder.set(fid.clone());
                                                            } else {
                                                                select.run(fid.clone());
                                                            }
                                                        }>
                                                        <span class="file-icon">
                                                            {if directory { icons::folder().into_any() } else { icons::book_open().into_any() }}
                                                        </span>
                                                        <span class="file-name">{file.name.clone()}</span>
                                                        <small class="file-kind-tag">
                                                            {if directory { "打开" } else { "关联" }}
                                                        </small>
                                                    </button>
                                                }
                                            }
                                        />
                                    </div>

                                    <Show when=move || !folder_loading.get() && files.get().is_empty()>
                                        <p class="picker-empty-hint">"此目录中没有 ZIP、7z 封包或子文件夹。"</p>
                                    </Show>
                                </div>
                            </Show>
                        </div>

                        <Show when=move || inspecting.get()>
                            <div class="game-inspecting-bar" role="status">
                                <div class="spinner"></div>
                                <span>"正在深度解析游戏入口与引擎结构…"</span>
                            </div>
                        </Show>

                        <div class="game-engine-fields">
                            <label class="editor-field-label">
                                <span>"运行引擎"</span>
                                <select
                                    class="editor-select"
                                    aria-label="游戏引擎"
                                    disabled=move || busy.get()
                                    prop:value=move || engine.get()
                                    on:change=move |e| {
                                        engine.set(event_target_value(&e));
                                        let first = entries.get_untracked().into_iter()
                                            .find(|p| revaro_core::luneri::engines::find(&engine.get_untracked()).is_some_and(|adapter| adapter.accepts(p)))
                                            .unwrap_or_default();
                                        entry.set(first);
                                    }>
                                    <For
                                        each=|| revaro_core::luneri::engines::ENGINES.iter().copied()
                                        key=|adapter| adapter.id
                                        children=|adapter| view! {
                                            <option value=adapter.id>{adapter.label}</option>
                                        }
                                    />
                                </select>
                            </label>

                            <label class="editor-field-label">
                                <span>"启动入口文件"</span>
                                <select
                                    class="editor-select"
                                    aria-label="启动入口"
                                    required
                                    disabled=move || busy.get()
                                    prop:value=move || entry.get()
                                    on:change=move |e| entry.set(event_target_value(&e))>
                                    <option value="">"请选择入口文件"</option>
                                    <For
                                        each=move || {
                                            entries.get().into_iter()
                                                .filter(|p| revaro_core::luneri::engines::find(&engine.get()).is_some_and(|adapter| adapter.accepts(p)))
                                                .collect::<Vec<_>>()
                                        }
                                        key=|p| p.clone()
                                        children=move |p| {
                                            let selected = p.clone();
                                            view! {
                                                <option value=p.clone() selected=move || entry.get() == selected>
                                                    {p.clone()}
                                                </option>
                                            }
                                        }
                                    />
                                </select>
                            </label>
                        </div>

                        <Show when=move || revaro_core::luneri::engines::find(&engine.get()).is_some_and(|adapter| adapter.key_config)>
                            <div class="editor-form-group">
                                <label class="editor-field-label">
                                    <span>"key.toml 配置（可选）"</span>
                                    <textarea
                                        class="editor-textarea"
                                        aria-label="Siglus key.toml"
                                        maxlength="16384"
                                        rows="3"
                                        placeholder="用于 Siglus 引擎密钥映射（非必填）"
                                        prop:value=move || config.get()
                                        on:input=move |e| config.set(event_target_value(&e))>
                                    </textarea>
                                </label>
                            </div>
                        </Show>

                        <div class="editor-form-group">
                            <label class="editor-field-label">"游戏封面海报"</label>
                            <div class="game-cover-field">
                                <div class="game-cover-sample">
                                    {move || if cover_preview.get().is_empty() {
                                        view! {
                                            <span class="cover-sample-icon">{icons::image()}</span>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <img src=move || cover_preview.get() alt="游戏封面预览" />
                                        }.into_any()
                                    }}
                                </div>
                                <div class="cover-upload-actions">
                                    <strong>"自定义封面图"</strong>
                                    <p>"系统已自动提取封面；也可上传自定义 JPEG / PNG 海报，最大 8 MiB。"</p>
                                    <div class="cover-buttons-row">
                                        <label class="upload-file-label">
                                            <span>"选择本地图片"</span>
                                            <input
                                                aria-label="上传游戏封面"
                                                type="file"
                                                accept="image/jpeg,image/png"
                                                disabled=move || busy.get()
                                                on:change=move |e| {
                                                    if let Some(input) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                                                        && let Some(file) = input.files().and_then(|f| f.get(0))
                                                    {
                                                        upload_cover.run(file);
                                                        input.set_value("");
                                                    }
                                                }
                                            />
                                        </label>
                                        <button
                                            class="game-reset-cover"
                                            type="button"
                                            disabled=move || busy.get()
                                            on:click=move |_| {
                                                cover.set(None);
                                                cover_preview.set(String::new());
                                                reset_cover.set(true);
                                            }>
                                            "恢复默认自动封面"
                                        </button>
                                    </div>
                                </div>
                            </div>
                        </div>

                        <Show when=move || !error.get().is_empty()>
                            <p class="form-error" role="alert">{move || error.get()}</p>
                        </Show>
                    </div>

                    <footer class="editor-footer">
                        <button type="button" class="secondary" disabled=move || busy.get() on:click=move |_| close.run(())>
                            "取消"
                        </button>
                        <button
                            type="submit"
                            class="primary"
                            disabled=move || busy.get() || inspecting.get() || name.get().trim().is_empty() || source_id.get().is_empty() || entry.get().is_empty()>
                            {move || if busy.get() { "正在保存…" } else { "保存游戏" }}
                        </button>
                    </footer>
                </form>
            </section>
        </DialogBackdrop>
    }
}
