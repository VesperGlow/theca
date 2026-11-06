//! In-place dialog for one file's expiring direct-download URL.

use leptos::prelude::*;
use revaro_core::model::File;

use crate::components::dialogs::DialogBackdrop;
use crate::logic::format::format_date;

#[component]
pub fn TemporaryLinkDialog(
    file: File,
    active: RwSignal<bool>,
    url: RwSignal<String>,
    created_at: RwSignal<String>,
    expires_at: RwSignal<String>,
    expiry: RwSignal<String>,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    copied: RwSignal<bool>,
    on_close: Callback<()>,
    on_copy: Callback<()>,
    on_revoke: Callback<()>,
    on_create: Callback<()>,
) -> impl IntoView {
    let file_name = file.name;
    let file_title = file_name.clone();
    let close_backdrop = on_close.clone();
    let close_header = on_close;
    let copy = on_copy;
    let revoke = on_revoke;
    let create = on_create;
    view! {
        <DialogBackdrop on_close=close_backdrop>
            <section class="modal share-modal" role="dialog" aria-modal="true" aria-labelledby="temporary-link-title">
                <header>
                    <div class="share-title"><span>"↗"</span><div><h2 id="temporary-link-title">"临时下载直链"</h2><p title=file_title>{file_name}</p></div></div>
                    <button type="button" aria-label="关闭" on:click=move |_| close_header.run(())>"×"</button>
                </header>
                <label class="share-description">"有效期 "
                    <select aria-label="临时直链有效期" prop:value=move || expiry.get() prop:disabled=move || busy.get() || active.get() on:change=move |event| expiry.set(event_target_value(&event))>
                        <option value="3600">"1 小时"</option><option value="86400">"24 小时"</option><option value="604800">"7 天"</option>
                    </select>
                </label>
                <Show when=move || !error.get().is_empty() fallback=|| ()><p class="form-error">{move || error.get()}</p></Show>
                <Show when=move || busy.get() fallback=move || view! {
                    <Show when=move || active.get() fallback=move || view! {
                        <p class="share-description">"生成后无需登录、Cookie 或 TOTP 即可下载原文件，支持 wget、curl、aria2 和断点续传。"</p>
                        <button class="primary share-create" type="button" on:click=move |_| create.run(())>"生成临时直链"</button>
                    }>
                        <p class="share-description">{move || format!("到期时间：{}", format_date(&expires_at.get()))}</p>
                        <div class="share-link"><input type="text" readonly prop:value=move || url.get() aria-label="临时下载直链" /><button class="primary" type="button" on:click=move |_| copy.run(())>{move || if copied.get() { "已复制" } else { "复制链接" }}</button></div>
                        <footer class="share-footer"><span></span><button class="danger-text" type="button" on:click=move |_| revoke.run(())>"撤销直链"</button></footer>
                    </Show>
                }>
                    <div class="state small"><div class="spinner"></div><p>"正在处理…"</p></div>
                </Show>
                <Show when=move || !created_at.get().is_empty() fallback=|| ()><p class="share-description">{move || format!("创建时间：{}", format_date(&created_at.get()))}</p></Show>
            </section>
        </DialogBackdrop>
    }
}
