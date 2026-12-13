//! Spike: pages of the dashboard declared in another crate, grafted into
//! the dashboard's module router under `/spike`.

pub mod app {
    pub mod spike {
        pub mod study_id;

        use topcoat::{
            Result,
            context::Cx,
            router::{href, page},
            view::{View, view},
        };

        #[page]
        pub async fn index(cx: &Cx) -> Result<impl View> {
            let _ = cx;
            Ok(view! {
                <main class="bg-[#12ab34] p-[13px]">
                    <h1>"spike list"</h1>
                    <a id="to-study" href=(href!(study_id::index, study_id::study_id: "abc"))>"study abc"</a>
                    <a id="to-dashboard" href=(href!("/research"))>"research"</a>
                </main>
            })
        }
    }
}

/// Called by the binary: a crate nothing refers to is left out by the
/// linker, its pages with it.
pub fn link() {}
