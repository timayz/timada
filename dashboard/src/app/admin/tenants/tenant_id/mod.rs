//! `/admin/tenants/{tenant_id}`: one tenant and the actions on it.

pub mod delete;
pub mod keep;
pub mod quota;
pub mod resume;
pub mod suspend;

use std::sync::Arc;

use timada_tenancy::count_open_invitations_of_tenant;
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{error::not_found, href, module_param, page, query_params},
    view::{View, attributes, view},
};

use super::{status_label, status_tone};
use crate::app::admin::require_admin;
use crate::app::auth::Flash;
use crate::app::t::slug::{index as tenant_page, slug};
use crate::app::tenants::tenancy;
use crate::auth::{now, user_labels};
use crate::components::badge::{BadgeVariant, badge};
use crate::components::button::{ButtonVariant, button};
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::media::quota::format_bytes;
use crate::store_api::StoreConnections;
use crate::ui::{
    LINK, Shell, document, empty_row, fact, facts, format_time, icons, notice, page_header,
    section_card, status_badge,
};

module_param!(pub tenant_id);

#[topcoat::router::query_params(error = bad_request)]
struct TenantQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn admin_tenant_url(
    cx: &Cx,
    tenant_id: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, tenant_id: tenant_id.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    require_admin(cx).await?;
    let id = tenant_id(cx);
    let query = query_params::<TenantQuery>(cx)?;
    let Some(tenant) = tenancy(cx)
        .load_tenant(id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
    else {
        return Err(not_found().into());
    };
    let connections = context::<Arc<StoreConnections>>(cx).count_tenant(&tenant.id);
    let pending = count_open_invitations_of_tenant(context::<Db>(cx), &tenant.id, now())
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let mut ids: Vec<String> = tenant.members.keys().cloned().collect();
    ids.push(tenant.created_by.clone());
    let labels = user_labels(cx, &ids).await?;
    let label_of = move |user_id: &str| -> String {
        labels
            .get(user_id)
            .cloned()
            .unwrap_or_else(|| user_id.to_owned())
    };
    let suspended = tenant.is_suspended();
    let closing = tenant.closing().cloned();
    let asked_by = closing.as_ref().map(|asked| label_of(&asked.requested_by));
    // What keeps it from being deleted, for the form that asks.
    let holds = if closing.is_none() {
        crate::shop_deletion::standing(context::<Db>(cx), &tenant.id, now())
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .holds()
    } else {
        Vec::new()
    };
    // What its pictures take, against what they may.
    let usage = context::<Arc<crate::media::Quota>>(cx)
        .usage_of(&tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let pictures_label = match usage.limit {
        Some(limit) => format!(
            "{} of {}{}",
            format_bytes(usage.used),
            format_bytes(limit),
            if usage.own_limit {
                ""
            } else {
                " (the platform's default)"
            }
        ),
        None => format!("{}, no quota", format_bytes(usage.used)),
    };
    let quota_mib = tenant
        .media_quota_bytes
        .map(|bytes| (bytes / (1024 * 1024)).to_string())
        .unwrap_or_default();
    let title = format!("{} · Tenants", tenant.name);
    let pending_label = format!(
        "{pending} pending invitation{}",
        if pending == 1 { "" } else { "s" }
    );

    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("admin_tenants").follows("tenancy"),
            page_header(
                title: &tenant.name,
                subtitle: Some("A tenant of the platform, as its administrators see it."),
                status_badge(tone: status_tone(suspended, closing.is_some()), (status_label(suspended, closing.is_some())))
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                title: Some("Overview"),
                facts(
                    fact(term: "Address", <a class=(LINK) href=(href!(tenant_page, slug: tenant.slug.clone()))><code>"/t/" (&tenant.slug)</code></a>)
                    fact(term: "Id", <code class="text-xs">(&tenant.id)</code>)
                    fact(term: "Created", <time datetime=(tenant.created_at)>(format_time(tenant.created_at))</time> " by " (label_of(&tenant.created_by)))
                    fact(
                        term: "Status",
                        attrs: attributes! { data-tenant-status="" },
                        (status_label(suspended, closing.is_some()))
                        if let Some(reason) = &tenant.suspended { ": " (reason) }
                        if let (Some(asked), Some(by)) = (&closing, &asked_by) {
                            ", on " <time datetime=(asked.delete_at)>(format_time(asked.delete_at))</time>
                            ", asked by " (by)
                            if asked.by_platform { " (an administrator)" }
                        }
                    )
                    fact(
                        term: "Pictures",
                        attrs: attributes! { data-tenant-pictures=(usage.used) },
                        (&pictures_label)
                    )
                    fact(
                        term: "Storefronts",
                        attrs: attributes! { data-tenant-connections=(connections) },
                        (match connections {
                            0 => "none connected to this node".to_owned(),
                            1 => "1 connected to this node".to_owned(),
                            n => format!("{n} connected to this node"),
                        })
                    )
                )
            )

            section_card(
                title: Some("Members"),
                <p class="mb-3 text-sm text-muted-foreground" data-pending-invitations="">(&pending_label)</p>
                table(
                    table_header(
                        table_row(
                            table_head("Member")
                            table_head("Role")
                        )
                    )
                    table_body(
                        if tenant.members.is_empty() {
                            empty_row(colspan: 2, text: "No member.")
                        }
                        for (user_id, role) in &tenant.members {
                            table_row(
                                table_cell(
                                    <a class=(LINK) href=(href!(crate::app::admin::users::user_id::user, crate::app::admin::users::user_id::user_id: user_id.clone()))>(label_of(user_id))</a>
                                )
                                table_cell(badge(variant: BadgeVariant::Secondary, (role)))
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("Picture storage"),
                description: Some("How much disk the tenant's pictures may take, in their two renditions. Blank puts it back on the platform's default."),
                <form method="post" action=(href!(quota::quota, tenant_id: tenant.id.clone())) class="flex flex-wrap items-end gap-3">
                    field(
                        attrs: attributes! { class="grow sm:max-w-xs" },
                        field_label(attrs: attributes! { for="media-quota" }, "Quota, in MiB")
                        input(attrs: attributes! { id="media-quota" name="quota_mib" type="number" min="1" step="1" inputmode="numeric" value=(&quota_mib) })
                    )
                    button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Set the quota")
                </form>
            )

            section_card(
                title: Some("Administration"),
                description: Some(if suspended {
                    "Resuming brings the tenant's pages and storefronts back."
                } else {
                    "Suspending takes the tenant's pages offline and disconnects its storefronts until it is resumed."
                }),
                attrs: attributes! { class="border-destructive/30" },
                if suspended {
                    <form method="post" action=(href!(resume::resume, tenant_id: tenant.id.clone()))>
                        button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, icon(data: icons::CHECK) "Resume tenant")
                    </form>
                } else {
                    <form method="post" action=(href!(suspend::suspend, tenant_id: tenant.id.clone())) class="flex flex-wrap items-end gap-3">
                        field(
                            attrs: attributes! { class="grow sm:max-w-md" },
                            field_label(attrs: attributes! { for="suspend-reason" }, "Reason")
                            input(attrs: attributes! { id="suspend-reason" name="reason" type="text" maxlength="200" required="" })
                        )
                        button(variant: ButtonVariant::Destructive, attrs: attributes! { type="submit" }, icon(data: icons::WARNING) "Suspend tenant")
                    </form>
                }
            )

            section_card(
                title: Some("Deletion"),
                description: Some(if closing.is_some() {
                    "Keeping the tenant takes the request back: it is as it was before, suspended still if it was."
                } else {
                    "Deleting takes the tenant offline at once and deletes it thirty days later, for good; one with no order, no customer and nothing published is deleted now. Its owners cannot take back a deletion asked here."
                }),
                attrs: attributes! { class="border-destructive/30" data-tenant-deletion="" },
                if closing.is_some() {
                    <form method="post" action=(href!(keep::keep, tenant_id: tenant.id.clone()))>
                        button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, icon(data: icons::CHECK) "Keep the tenant")
                    </form>
                } else if !holds.is_empty() {
                    <p class="text-sm" data-deletion-holds="">
                        "It cannot be deleted while something is open in it: "
                        (holds.join(", ")) "."
                    </p>
                } else {
                    <form method="post" action=(href!(delete::delete, tenant_id: tenant.id.clone())) class="flex flex-wrap items-end gap-3">
                        field(
                            attrs: attributes! { class="grow sm:max-w-md" },
                            field_label(attrs: attributes! { for="delete-name" }, "To confirm, type what the tenant is called")
                            input(attrs: attributes! { id="delete-name" name="name" type="text" required="" autocomplete="off" })
                        )
                        button(variant: ButtonVariant::Destructive, attrs: attributes! { type="submit" }, icon(data: icons::WARNING) "Delete tenant")
                    </form>
                }
            )
        )
    })
}
