//! Shared book-progress presentation.
use crate::api;
use leptos::prelude::*;

#[component]
pub(crate) fn BookProgressBar(
    #[prop(optional_no_strip)] percent: Option<f64>,
    #[prop(optional)] file_id: Option<String>,
) -> impl IntoView {
    let progress = RwSignal::new(percent.filter(|p| p.is_finite() && *p > 0.0));
    if let Some(id) = file_id {
        leptos::task::spawn_local(async move {
            if let Ok(value) = api::books::fetch_book_progress(&id).await {
                let _ = progress.try_set(value.percent.filter(|p| p.is_finite() && *p > 0.0));
            }
        });
    }
    view! {
        {move ||progress.get().map(|p|view! {
            <div class="book-reading-progress" role="progressbar" aria-label="阅读进度" aria-valuemin="0" aria-valuemax="100" aria-valuenow=p.clamp(0.0,100.0) title=format!("已读 {p:.1}%")>
                <span style:width=format!("{}%",p.clamp(0.0,100.0))></span>
            </div>
        })}
    }
}
