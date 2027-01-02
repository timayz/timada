//! The e-mails this application sends: a code that proves an address, an
//! invitation to join a tenant or to create an account, a notice to a shop's
//! members that a contact message arrived, and, speaking for a shop, its
//! shoppers' sign-in codes,
//! order confirmations, requests for a review and the links that confirm a
//! subscription to its news.

use std::sync::Arc;

use timada_core::{Rendition, write_money};

use anyhow::Context as _;
use topcoat::{
    Result,
    context::{Cx, context},
    mail::{Mail, Mailbox, SmtpTransport, TextBody, send},
    view::{Unescaped, view},
};

use timada_newsletter::CONFIRM_TTL_SECS;
use timada_orders::wire::ParcelAnswer;
use timada_orders::{OrderState, ParcelState};
use timada_reviews::REVIEW_LINK_TTL_SECS;
use timada_shoppers::CODE_TTL_SECS;
use timada_tenancy::{
    AddressVars, AutomationCustomerVars, AutomationDiscountVars, AutomationOrderVars, DeliveryVars,
    DiscountVars, LineVars, MailVars, NewProductVars, NewsletterConfirmationVars, NewsletterVars,
    OrderCancelledVars, OrderConfirmationVars, OrderDocumentsVars, OrderGoodsRemovedVars,
    OrderPaidVars, OrderReplacementVars, OrderShippedVars, OrderVars, ParcelNewsVars,
    ParcelStepVars, ParcelVars, RemovedGoodsVars, RenderedMail, ReplacementChoiceVars,
    ReplacementVars, ReviewOrderVars, ReviewRequestVars, ShippingMethodVars, ShopMailKind,
    ShopVars, ShopperCodeVars, TenantState, render, render_text,
};

use timada_identity::ChallengePurpose;

use crate::config;
use crate::media::Media;
use crate::shop_mail::{NoMarketingServer, ShopMail, ShopSender, shop_sender};

/// Who the codes come from (`mail.from`).
#[derive(Debug, Clone)]
pub struct MailSender(pub Mailbox);

/// What the router needs to send mail: the transport behind [`send`] and
/// the sender.
pub struct PlatformMailer {
    pub transport: topcoat::mail::Mailer,
    pub sender: MailSender,
}

/// From the configuration (already validated by `Config::load`).
pub fn build(config: &config::MailConfig) -> anyhow::Result<PlatformMailer> {
    let transport = SmtpTransport::from_url(&config.smtp_url)
        .context("mail.smtp_url")?
        .build();
    let from: Mailbox = config.from.parse().context("mail.from")?;
    Ok(PlatformMailer {
        transport: topcoat::mail::Mailer::new(transport),
        sender: MailSender(from),
    })
}

/// Mails `code` to `to`, worded for what it proves. The code is never
/// logged; a delivery failure is.
pub async fn send_code(cx: &Cx, to: &str, purpose: ChallengePurpose, code: &str) -> Result<()> {
    let mail = code_mail(cx, to, purpose, code).await?;
    send(cx, mail).await?;
    Ok(())
}

/// Mails an invitation link. `link` is absolute (the recipient is not on
/// this site yet).
pub async fn send_invitation(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    inviter: &str,
    role_label: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("You are invited to join {tenant_name} on Timada");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p><strong>(inviter)</strong> " invites you to join " <strong>(tenant_name)</strong> " as " <strong>(role_label)</strong> "."</p>
                <p><a href=(link)>"Accept the invitation"</a></p>
                <p>"Or open this address: " (link)</p>
                <p>"The link is valid for 7 days. If you do not know this tenant, you can ignore this message."</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Mails the link of root's invitation to create an account. `link` is
/// absolute (the recipient is not on this site yet).
pub async fn send_account_invitation(cx: &Cx, to: &str, link: &str) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject("You are invited to create your Timada account")
        .html(
            cx,
            view! {
                <p>"You are invited to create an account on Timada for " <strong>(to)</strong> "."</p>
                <p><a href=(link)>"Create your account"</a></p>
                <p>"Or open this address: " (link)</p>
                <p>"The link is valid for 7 days and works once. If you did not expect this message, you can ignore it."</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that `first_name` wrote through the
/// contact form, with a link to the inbox. Nothing else the visitor wrote
/// travels: the shop may erase the message later, mailboxes keep theirs.
pub async fn send_message_notification(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    first_name: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("A message is waiting for {tenant_name}");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p><strong>(first_name)</strong> " wrote to " <strong>(tenant_name)</strong> " through its contact form."</p>
                <p><a href=(link)>"Read the messages"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that changes prepared for the shop wait
/// for an answer, with a link to the list. What they would change stays on
/// the dashboard.
pub async fn send_proposals_notice(cx: &Cx, to: &str, tenant_name: &str, link: &str) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("Changes wait for your approval on {tenant_name}");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"Changes were prepared for " <strong>(tenant_name)</strong> ". Nothing is applied until someone approves it."</p>
                <p><a href=(link)>"Read what waits"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells an owner of `company_name` that AliExpress no longer takes the
/// access its account gave, with a link to the page where it is connected
/// again.
pub async fn send_aliexpress_lapsed(
    cx: &Cx,
    to: &str,
    company_name: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("Connect the AliExpress account of {company_name} again");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"AliExpress no longer accepts the access the account of " <strong>(company_name)</strong> " gave, and would not renew it."</p>
                <p>"Until an owner connects the account again, its shops' imported products are no longer read for price and stock, no order is placed on AliExpress and no parcel is followed."</p>
                <p><a href=(link)>"Connect the AliExpress account again"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells an owner of `company_name`, ahead, that AliExpress renews the
/// access its account gave until `until` (a date and time, as text) and no
/// further, with a link to the page where it is connected again.
pub async fn send_aliexpress_ending(
    cx: &Cx,
    to: &str,
    company_name: &str,
    until: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("The AliExpress connection of {company_name} ends soon");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"AliExpress renews the access the account of " <strong>(company_name)</strong> " gave until " <strong>(until)</strong> " and no further."</p>
                <p>"Unless an owner connects the account again before then, the access runs out soon after: its shops' imported products are no longer read for price and stock, no order is placed on AliExpress and no parcel is followed."</p>
                <p><a href=(link)>"Connect the AliExpress account again"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells an owner of `tenant_name` that Merchant Center turned against
/// something of the shop's: `refused` products refused that were not,
/// `issues` new issues on the account, with a link to the page that names
/// them.
pub async fn send_merchant_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    refused: usize,
    issues: usize,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("Merchant Center needs a look on {tenant_name}");
    let products = match refused {
        0 => String::new(),
        1 => "1 product that Google showed is now refused.".to_owned(),
        n => format!("{n} products that Google showed are now refused."),
    };
    let account = match issues {
        0 => String::new(),
        1 => "Google holds a new issue against the Merchant Center account.".to_owned(),
        n => format!("Google holds {n} new issues against the Merchant Center account."),
    };
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"Something changed for the worse in Merchant Center for " <strong>(tenant_name)</strong> "."</p>
                if !products.is_empty() { <p>(&products)</p> }
                if !account.is_empty() { <p>(&account)</p> }
                <p><a href=(link)>"See what Google says"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells an owner of `tenant_name` that the shop's sales into a state of the
/// United States near the state's sales tax threshold, or `passed` it:
/// `amount` over `sales` sales so far this year, with a link to the report
/// that sets each state against its threshold.
pub async fn send_sales_tax_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    (state, passed): (&str, bool),
    (amount, sales): (&str, u64),
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = if passed {
        format!("{tenant_name} passed the sales tax threshold of {state}")
    } else {
        format!("{tenant_name} nears the sales tax threshold of {state}")
    };
    let stands = if passed {
        "have passed the threshold from which the state asks a seller from elsewhere to register and collect its sales tax."
    } else {
        "are close to the threshold from which the state asks a seller from elsewhere to register and collect its sales tax."
    };
    let counted = match sales {
        1 => "1 sale".to_owned(),
        n => format!("{n} sales"),
    };
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"The sales of " <strong>(tenant_name)</strong> " delivered in " <strong>(state)</strong> " this year " (stands)</p>
                <p>"So far this year: " (amount) " over " (&counted) "."</p>
                <p>"This is a count, not a ruling: each state has its own way of counting, and timada collects no sales tax at checkout. Have the state's own rule read before the threshold is passed."</p>
                <p><a href=(link)>"See each state against its threshold"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells an owner of `tenant_name` that a checkpoint's day came: which one
/// (`label`), what its numbers say (`advice`, `why`), the numbers
/// themselves, and a link to the page where the decision is recorded.
pub async fn send_checkpoint_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    (label, advice, why): (&str, &str, &str),
    figures: &[(String, String)],
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("{label} of {tenant_name}: {advice}");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>(label) " of " <strong>(tenant_name)</strong> " has come. Its numbers say: " <strong>(advice)</strong> "."</p>
                <p>(why)</p>
                <ul>
                    for (name, value) in figures {
                        <li>(name) ": " (value)</li>
                    }
                </ul>
                <p>"This is advice: nothing is switched off by itself. Record what you decide, and why."</p>
                <p><a href=(link)>"Open the checkpoints"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Reminds a member of `tenant_name` that the hold on the shopper's card
/// for order `reference`, which AliExpress may have, lapses at `lapses_at`
/// (unix seconds): the payment is to be taken before, with a link to the
/// order. Nothing the shopper wrote travels.
pub async fn send_hold_lapse_reminder(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    reference: &str,
    lapses_at: u64,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let until = timada_core::civil::format_time(lapses_at);
    let subject = format!("Order {reference}: take the payment before {until}");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"The money of order " <strong>(reference)</strong> " for " <strong>(tenant_name)</strong> " is held for the shop until " <strong>(&until)</strong> ", and AliExpress may have the order."</p>
                <p>"Check AliExpress and take the payment before then. Once the hold lapses, the money can no longer be taken, while AliExpress ships goods the shop paid for."</p>
                <p>"If the order is not on AliExpress, say so on the order's page: the shopper may then cancel it, and the hold lapses harmlessly."</p>
                <p><a href=(link)>"Open the order"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that a refund of `amount` (written out,
/// with its currency) on order `reference` failed at Stripe, `reason` being
/// Stripe's word for why when it gave one, and what to do, with a link to
/// the order. `again`: it was made a second time in Stripe, and that one
/// failed too. Nothing the shopper wrote travels.
pub async fn send_refund_failed_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    reference: &str,
    amount: &str,
    (reason, again): (Option<&str>, bool),
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = if again {
        format!("Order {reference}: the second refund of {amount} failed too")
    } else {
        format!("Order {reference}: the refund of {amount} did not reach the shopper")
    };
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>(if again { "You refunded it again in Stripe, and Stripe could not make that one either: the refund of " } else { "Stripe could not make the refund of " }) <strong>(amount)</strong> " on order " <strong>(reference)</strong> " for " <strong>(tenant_name)</strong> if let Some(reason) = reason { " (Stripe said: " (reason) ")" } ". The shopper has not received it."</p>
                <p>"The money is back on the shop's Stripe balance, and Stripe will not send it again on its own. Send it to the shopper another way, a bank transfer for instance: ask them where."</p>
                <p>"Once it is sent, say so on the order's page (" <em>"Paid back another way"</em> "), with a word of how. The order still counts the refund, and its credit note stands: nothing is to be refunded again from the order's page."</p>
                <p>(if again { "A third refund in Stripe is likely to fail as well. If you make one all the same, refund" } else { "If you would rather refund it again in Stripe, refund" }) " exactly this amount: it is then taken as this one made good, and counted once, with nothing to say on the order's page. Another amount counts as one more refund, with a credit note of its own."</p>
                <p><a href=(link)>"Open the order"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that the market of `country` (its name)
/// no longer answers as it should since a new storefront was deployed:
/// `found` is what the check found wrong, a sentence a line, `before` what
/// was wrong before that deployment already, and `link` leads to the
/// country's path.
pub async fn send_market_check_failed_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    country: &str,
    (found, before): (&[String], &[String]),
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!(
        "{tenant_name}: the shop in {country} has to be looked at since the storefront was deployed"
    );
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"A new storefront was deployed for " <strong>(tenant_name)</strong> ". timada read the shop again as a shopper in " <strong>(country)</strong> " finds it, and this does not hold:"</p>
                <ul>
                    for line in found {
                        <li>(line)</li>
                    }
                </ul>
                if !before.is_empty() {
                    <p>"This did not hold before it either:"</p>
                    <ul>
                        for line in before {
                            <li>(line)</li>
                        }
                    </ul>
                }
                <p>"Nothing was paused or switched off. Put it right and check the market again, or say on the country's path that the campaign goes on as it is."</p>
                <p><a href=(link)>"Open the country's path"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that a payment given back to a shopper
/// with no order placed for it never arrived: the refund of `amount`
/// (written out, with its currency) of the payment `payment_id` failed at
/// Stripe, `reason` being Stripe's word for why when it gave one.
/// `reference` is the order the cart became, paid by another payment, when
/// it did; `link` leads to that order, or to the list of orders, where the
/// shopper's address is. The address itself does not travel.
#[allow(clippy::too_many_arguments)]
pub async fn send_return_failed_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    amount: &str,
    payment_id: &str,
    reference: Option<&str>,
    reason: Option<&str>,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject =
        format!("{tenant_name}: a payment of {amount} given back did not reach the shopper");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"A shopper of " <strong>(tenant_name)</strong> " paid " <strong>(amount)</strong> " (payment " (payment_id) ") that bought nothing, and the money was sent back. Stripe could not make that refund" if let Some(reason) = reason { " (Stripe said: " (reason) ")" } ". The shopper has not received it."</p>
                if let Some(reference) = reference {
                    <p>"It was a second payment of the cart that became order " <strong>(reference)</strong> ", which another payment paid."</p>
                } else {
                    <p>"No order was placed with it: what the shopper wanted was gone when the payment came, or the amount did not match."</p>
                }
                <p>"The money is back on the shop's Stripe balance, and Stripe will not send it again on its own. Send it to the shopper another way, a bank transfer for instance: ask them where."</p>
                if reference.is_some() {
                    <p><a href=(link)>"Open the order"</a></p>
                } else {
                    <p><a href=(link)>"Open the orders"</a> ": the payment is listed there with the shopper's address."</p>
                }
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member of `tenant_name` that order `reference`, whose money was
/// taken, waits with goods nobody will send, and that it ends on its own at
/// `ends_at` (unix seconds; `None` for one nothing ends, no supplier buying
/// anything of it any more), with a link to the order. `goods` names the
/// goods AliExpress will not send with nothing offered in their place
/// (`Mug × 2`); empty, the order itself was never taken by AliExpress.
/// Nothing the shopper wrote travels.
pub async fn send_unsent_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    reference: &str,
    goods: &[String],
    ends_at: Option<u64>,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let until = ends_at.map(timada_core::civil::format_time);
    let subject = if goods.is_empty() {
        format!("Order {reference}: paid, and not placed on AliExpress")
    } else {
        format!("Order {reference}: paid, and AliExpress will not send some of its goods")
    };
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                if goods.is_empty() {
                    <p>"The shopper paid order " <strong>(reference)</strong> " for " <strong>(tenant_name)</strong> ", and AliExpress has no order for it: it was not placed there, or AliExpress refused it."</p>
                    if let Some(until) = &until {
                        <p>"Place it from the order's page. If it is still not placed on " <strong>(until)</strong> ", the order is cancelled and the shopper refunded."</p>
                    } else {
                        <p>"AliExpress sells the shop nothing of it any more: send it yourself and mark it as fulfilled, or cancel it from the order's page. Nothing ends it on its own."</p>
                    }
                } else {
                    <p>"The shopper paid order " <strong>(reference)</strong> " for " <strong>(tenant_name)</strong> ", and AliExpress will not send these goods:"</p>
                    <ul>
                        for named in goods {
                            <li>(named)</li>
                        }
                    </ul>
                    <p>"Offer the shopper other products in their place from the order's page, or take the goods out of the order. If nothing is offered by " <strong>(until.as_deref().unwrap_or_default())</strong> ", the goods are refunded, and the order cancelled when they were all it held."</p>
                }
                <p>"The shopper is told nothing in the meantime."</p>
                <p><a href=(link)>"Open the order"</a></p>
                <p>"Or open this address: " (link)</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells `to` that the scheduled export of `what` ("orders") of shop
/// `tenant_name` is ready for the days `first_day` to `last_day`, with a
/// link to it. The file does not travel: the link opens it for a member
/// signed in whose role reads it.
pub async fn send_export_ready(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    what: &str,
    first_day: &str,
    last_day: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let days = if first_day == last_day {
        first_day.to_owned()
    } else {
        format!("{first_day} to {last_day}")
    };
    let subject = format!("{tenant_name}: the export of {what} is ready ({days})");
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                <p>"The export of the " (what) " of " <strong>(tenant_name)</strong> " for " <strong>(&days)</strong> " is ready."</p>
                <p><a href=(link)>"Download it from the dashboard"</a></p>
                <p>"Or open this address: " (link)</p>
                <p>"The file is not attached: sign in with an account of the shop that may read it. This mail is sent on a schedule an owner of the shop set, and stops when they take it off."</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Tells a member what an automation scenario of their shop wants them to
/// know: the merchant's subject and note, and a link to what started the
/// run. Nothing a shopper wrote travels.
pub async fn send_automation_notice(
    cx: &Cx,
    to: &str,
    tenant_name: &str,
    scenario: &str,
    subject: &str,
    note: &str,
    link: &str,
) -> Result<()> {
    let from = context::<MailSender>(cx).0.clone();
    let subject = format!("{tenant_name}: {subject}");
    let paragraphs: Vec<&str> = note
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .collect();
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&subject)
        .html(
            cx,
            view! {
                for paragraph in &paragraphs {
                    <p>(paragraph)</p>
                }
                <p><a href=(link)>"Open it in the dashboard"</a></p>
                <p>"Or open this address: " (link)</p>
                <p>"Sent by the automation “" (scenario) "” of " <strong>(tenant_name)</strong> "."</p>
            },
        )
        .await?
        .build()?;
    send(cx, mail).await?;
    Ok(())
}

/// Sends one of a shop's mails to `to`, in the merchant's wording when the
/// shop has one and in the built-in one otherwise (in the mail's language
/// when the build has it in it, in English otherwise). The wording is the
/// shopper's `language`'s when the shop mails in it and worded the mail,
/// else the default language's ([`TenantState::mail_template_for`]). The
/// mail speaks for the shop, not for the platform: it comes through the
/// server the shop picked for its mails to shoppers, from that server's
/// address, when it picked one, under the shop's name in any case.
///
/// A merchant's template that fails to render (it was checked when saved,
/// but an order may hold what the sample did not) is logged and the
/// built-in wording sent instead, so the shopper still gets the mail. A
/// plain-text part that fails alone is logged too, and the text derived
/// from the HTML sent instead. The merchant's plain text never goes out
/// with the built-in HTML.
async fn send_shop_mail(
    cx: &Cx,
    shop: &TenantState,
    kind: ShopMailKind,
    to: &str,
    vars: &MailVars,
    language: Option<&str>,
) -> Result<()> {
    // The language the mail goes out in, for the built-in wording.
    let spoken = language
        .filter(|language| shop.mails_in(language))
        .unwrap_or_else(|| shop.mail_default_language());
    let built_in = || {
        render(
            kind.default_subject_in(spoken),
            kind.default_html_in(spoken),
            None,
            vars,
        )
    };
    let rendered = match shop.mail_template_for(kind, language) {
        Some(template) => match render(&template.subject, &template.html, None, vars) {
            Ok(mut rendered) => {
                // The merchant's plain text goes only with the merchant's HTML.
                if let Some(text) = template.text.as_deref() {
                    match render_text(text, vars) {
                        Ok(text) => rendered.text = Some(text),
                        Err(err) => tracing::warn!(
                            tenant = %shop.id,
                            mail = kind.key(),
                            language = language.unwrap_or("-"),
                            error = %err,
                            "the shop's plain-text part failed, sending the text derived from the HTML"
                        ),
                    }
                }
                Ok(rendered)
            }
            Err(err) => {
                tracing::warn!(
                    tenant = %shop.id,
                    mail = kind.key(),
                    language = language.unwrap_or("-"),
                    error = %err,
                    "the shop's mail template failed, sending the built-in one"
                );
                built_in()
            }
        },
        None => built_in(),
    }
    .map_err(|err| topcoat::Error::from_anyhow(anyhow::anyhow!("{}: {err}", kind.key())))?;
    send_rendered(cx, shop, to, rendered).await
}

/// Sends a rendered shop mail from the shop (see [`send_shop_mail`]).
pub async fn send_rendered(
    cx: &Cx,
    shop: &TenantState,
    to: &str,
    rendered: RenderedMail,
) -> Result<()> {
    send_rendered_with(cx, shop, to, rendered, Vec::new()).await
}

/// [`send_rendered`] with `headers` of its own.
async fn send_rendered_with(
    cx: &Cx,
    shop: &TenantState,
    to: &str,
    rendered: RenderedMail,
    headers: Vec<(String, String)>,
) -> Result<()> {
    let sender = shop_sender(cx, shop).await?;
    send_rendered_via(cx, &sender, to, rendered, headers).await
}

/// Sends a rendered shop mail through `sender`, whoever that is.
pub async fn send_rendered_via(
    cx: &Cx,
    sender: &ShopSender,
    to: &str,
    rendered: RenderedMail,
    headers: Vec<(String, String)>,
) -> Result<()> {
    let from = sender.from.clone();
    // The template's markup was checked when it was saved (no scripts,
    // frames, forms or handlers) and every variable in it is escaped, so the
    // rendered HTML is safe to send as is.
    let html = Unescaped::new_unchecked(rendered.html);
    // The merchant's own plain text, or the one derived from the HTML.
    let text = rendered.text.map_or(TextBody::FromHtml, TextBody::Text);
    let mail = Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(&rendered.subject)
        .html(cx, view! { (html) })
        .await?
        .text(text)
        .headers(headers)
        .build()?;
    sender.send(cx, mail).await?;
    Ok(())
}

/// The languages the storefront is read in (`storefront`: its main one
/// and the others, a country's wording counted as its language) that the
/// shop does not mail in, in the storefront's order: a shopper who reads
/// one of them is mailed in the shop's default language. None for a shop
/// that picked no languages for its mails: they follow the storefront's
/// ([`crate::mail_languages`]), a moment after each change, and that moment
/// is not worth a warning.
pub fn not_mailed_in(shop: &TenantState, storefront: &timada_pages::ShopLanguages) -> Vec<String> {
    if shop.mail_languages.is_none() {
        return Vec::new();
    }
    std::iter::once(storefront.main.clone())
        .chain(storefront.spoken())
        .filter(|language| !language.is_empty() && !shop.mails_in(language))
        .collect()
}

/// What a page says of the languages of [`not_mailed_in`], when there are
/// any: « Shoppers who read German or Dutch are mailed in French: … ».
pub fn not_mailed_notice(
    shop: &TenantState,
    storefront: &timada_pages::ShopLanguages,
) -> Option<String> {
    let name = |code: &str| {
        timada_core::languages::language_name(code)
            .unwrap_or(code)
            .to_owned()
    };
    let missing: Vec<String> = not_mailed_in(shop, storefront)
        .iter()
        .map(|code| name(code))
        .collect();
    let (last, first) = missing.split_last()?;
    let listed = if first.is_empty() {
        last.clone()
    } else {
        format!("{} or {last}", first.join(", "))
    };
    Some(format!(
        "Shoppers who read {listed} are mailed in {}: their sign-in code, their order's confirmation and their parcels' news. The mails have languages of their own, on the Mail page.",
        name(shop.mail_default_language())
    ))
}

/// The shop as its mails' templates see it: its name and branding, the
/// logo as an address a mail client can load.
pub fn shop_vars(cx: &Cx, shop: &TenantState) -> ShopVars {
    let branding = shop.mail_branding.as_ref();
    ShopVars {
        name: shop.name.clone(),
        logo_url: branding
            .and_then(|branding| branding.logo.as_ref())
            .map(|logo| context::<Arc<Media>>(cx).url(&shop.id, &logo.id, Rendition::Listing)),
        accent: branding.and_then(|branding| branding.accent.clone()),
        footer: branding.and_then(|branding| branding.footer.clone()),
    }
}

/// Mails a shop's sign-in code to one of its shoppers. `language` is the
/// shopper's, as the storefront reported it with the request.
pub async fn send_shopper_code(
    cx: &Cx,
    to: &str,
    shop: &TenantState,
    code: &str,
    language: Option<&str>,
) -> Result<()> {
    let vars = MailVars::ShopperCode(ShopperCodeVars {
        shop: shop_vars(cx, shop),
        code: code.to_owned(),
        valid_minutes: CODE_TTL_SECS / 60,
    });
    send_shop_mail(cx, shop, ShopMailKind::ShopperCode, to, &vars, language).await
}

fn address_vars(
    name: &str,
    line1: &str,
    line2: Option<&String>,
    postal_code: &str,
    city: &str,
    country: &str,
) -> AddressVars {
    AddressVars {
        name: name.to_owned(),
        line1: line1.to_owned(),
        line2: line2.cloned(),
        postal_code: postal_code.to_owned(),
        city: city.to_owned(),
        country: country.to_owned(),
    }
}

/// An order as the order confirmation's template sees it, its amounts
/// written with the currency as `language`, the one the mail goes out in,
/// writes them: as the storefront wrote them when the shopper ordered.
fn order_vars(order: &OrderState, language: &str) -> OrderVars {
    let currency = &order.currency;
    let format_money = |cents: u64, currency: &str| write_money(language, cents, currency);
    let ship = &order.shipping;
    OrderVars {
        reference: order.reference.clone(),
        email: order.email.clone(),
        lines: order
            .lines
            .iter()
            .map(|line| LineVars {
                name: line.name.clone(),
                variant: line.variant_label.clone(),
                quantity: line.quantity,
                amount: format_money(line.amount_cents(), currency),
            })
            .collect(),
        subtotal: format_money(order.subtotal_cents(), currency),
        discount: order.discount.as_ref().map(|discount| DiscountVars {
            code: discount.code.clone(),
            amount: format_money(discount.amount_cents, currency),
        }),
        shipping_method: order
            .shipping_charge
            .as_ref()
            .map(|shipping| ShippingMethodVars {
                name: shipping.name.clone(),
                amount: format_money(shipping.amount_cents, currency),
                free: shipping.amount_cents == 0,
            }),
        total: format_money(order.total_cents, currency),
        delivery: order.delivery_window().map(|days| DeliveryVars {
            min_days: days.min,
            max_days: days.max,
        }),
        shipping_address: address_vars(
            &ship.name,
            &ship.line1,
            ship.line2.as_ref(),
            &ship.postal_code,
            &ship.city,
            &ship.country,
        ),
        billing_address: order.billing.as_ref().map(|bill| {
            address_vars(
                &bill.name,
                &bill.line1,
                bill.line2.as_ref(),
                &bill.postal_code,
                &bill.city,
                &bill.country,
            )
        }),
        note: order.note.clone(),
    }
}

/// The confirmation of an order whose total holds all its taxes: what the
/// tests of the mail itself send. `link` is the order's page on the
/// shop's storefront, when the merchant said where it lives.
#[cfg(test)]
pub async fn send_order_confirmation(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    link: Option<&str>,
) -> Result<()> {
    send_order_confirmation_saying(cx, shop, order, link, false).await
}

/// Mails a shop's confirmation of an order just placed to its shopper,
/// saying when the money only waits on their card, and, when
/// `taxes_at_delivery`, that VAT and customs duty are asked for when the
/// parcel arrives: the total holds none for goods taxed when they are
/// imported (#1094). `link` is the order's page on the shop's storefront,
/// when the merchant said where it lives.
pub async fn send_order_confirmation_saying(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    link: Option<&str>,
    taxes_at_delivery: bool,
) -> Result<()> {
    let vars = MailVars::OrderConfirmation(Box::new(OrderConfirmationVars {
        shop: shop_vars(cx, shop),
        order: order_vars(
            order,
            order_mail_language(shop, ShopMailKind::OrderConfirmation, order),
        ),
        link: link.map(str::to_owned),
        payment_held: order.supplier.is_some() && !order.is_paid(),
        taxes_at_delivery,
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that the money of their order was taken; its page
/// (`link`) holds the invoice.
pub async fn send_order_paid(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    link: Option<&str>,
) -> Result<()> {
    let vars = MailVars::OrderPaid(Box::new(OrderPaidVars {
        shop: shop_vars(cx, shop),
        order: order_vars(
            order,
            order_mail_language(shop, ShopMailKind::OrderPaid, order),
        ),
        link: link.map(str::to_owned),
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that their order is cancelled: whether money goes back
/// to them, or nothing was charged.
pub async fn send_order_cancelled(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    link: Option<&str>,
) -> Result<()> {
    let vars = MailVars::OrderCancelled(Box::new(OrderCancelledVars {
        shop: shop_vars(cx, shop),
        order: order_vars(
            order,
            order_mail_language(shop, ShopMailKind::OrderCancelled, order),
        ),
        link: link.map(str::to_owned),
        refunded: order.refunded_cents > 0,
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that the supplier no longer has goods of their order,
/// with what the shop offers in their place (`offers`, the ones this mail
/// is about) and until when they choose, the day written out in the
/// language the mail goes out in.
pub async fn send_order_replacement(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    offers: &[&timada_orders::ReplacementOffer],
    link: Option<&str>,
) -> Result<()> {
    let language = order_mail_language(shop, ShopMailKind::OrderReplacement, order);
    let currency = &order.currency;
    let format_money = |cents: u64, currency: &str| write_money(language, cents, currency);
    let replacements = offers
        .iter()
        .filter_map(|offer| {
            let lines: Vec<_> = order
                .lines
                .iter()
                .filter(|line| {
                    line.product_id == offer.product_id && line.variant_id == offer.variant_id
                })
                .collect();
            let first = lines.first()?;
            Some(ReplacementVars {
                name: first.name.clone(),
                variant: first.variant_label.clone(),
                quantity: lines.iter().map(|line| line.quantity).sum(),
                choices: offer
                    .choices
                    .iter()
                    .map(|choice| {
                        // What the order is worth less with it, or, once
                        // the money is taken, what is refunded: a discount
                        // code keeping its share either way.
                        let back: u64 = order.replacement_less_cents(
                            &offer.product_id,
                            offer.variant_id.as_deref(),
                            Some(choice),
                        );
                        ReplacementChoiceVars {
                            name: choice.name.clone(),
                            variant: choice.variant_label.clone(),
                            price: format_money(choice.unit_for(first.unit_amount_cents), currency),
                            back: (back > 0).then(|| format_money(back, currency)),
                        }
                    })
                    .collect(),
            })
        })
        .collect();
    let answer_before = offers
        .iter()
        .map(|offer| offer.answer_before)
        .min()
        .unwrap_or_default();
    let vars = MailVars::OrderReplacement(Box::new(OrderReplacementVars {
        shop: shop_vars(cx, shop),
        order: order_vars(order, language),
        link: link.map(str::to_owned),
        replacements,
        answer_before: long_date(answer_before, language),
        paid: order.is_paid(),
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that goods their supplier will not send left their
/// order (`answer`, how they were settled), and what goes back to them for
/// it: refunded once the money was taken, never charged while it is only
/// held. The order shown is the one that goes on.
pub async fn send_order_goods_removed(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    answer: &timada_orders::ReplacementAnswer,
    link: Option<&str>,
) -> Result<()> {
    let language = order_mail_language(shop, ShopMailKind::OrderGoodsRemoved, order);
    let vars = MailVars::OrderGoodsRemoved(Box::new(OrderGoodsRemovedVars {
        shop: shop_vars(cx, shop),
        order: order_vars(order, language),
        link: link.map(str::to_owned),
        goods: RemovedGoodsVars {
            name: answer.name.clone(),
            variant: answer.variant_label.clone(),
            quantity: answer.quantity,
        },
        back: (answer.back_cents > 0)
            .then(|| write_money(language, answer.back_cents, &order.currency)),
        paid: answer.paid,
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that the two documents of an exchange of goods were
/// issued (#1090): `answer` is the exchange, `taken` what was sent in
/// place of its goods, `credit_note` and `invoice` the numbers of the
/// documents, which the order's page lists.
pub async fn send_order_documents(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    (answer, taken): (
        &timada_orders::ReplacementAnswer,
        &timada_orders::ReplacementChoice,
    ),
    (credit_note, invoice): (&str, &str),
    link: Option<&str>,
) -> Result<()> {
    let language = order_mail_language(shop, ShopMailKind::OrderDocuments, order);
    let vars = MailVars::OrderDocuments(Box::new(OrderDocumentsVars {
        shop: shop_vars(cx, shop),
        order: order_vars(order, language),
        link: link.map(str::to_owned),
        credit_note: credit_note.to_owned(),
        invoice: invoice.to_owned(),
        goods: RemovedGoodsVars {
            name: answer.name.clone(),
            variant: answer.variant_label.clone(),
            quantity: answer.quantity,
        },
        sent: match &taken.variant_label {
            Some(variant) => format!("{} · {variant}", taken.name),
            None => taken.name.clone(),
        },
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// Mails the shopper that their order left, with its parcel number and the
/// carrier's page when the merchant gave one; the order's page, linked
/// either way, is where the parcel's steps show.
pub async fn send_order_shipped(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    link: Option<&str>,
) -> Result<()> {
    let vars = MailVars::OrderShipped(Box::new(OrderShippedVars {
        shop: shop_vars(cx, shop),
        order: order_vars(
            order,
            order_mail_language(shop, ShopMailKind::OrderShipped, order),
        ),
        link: link.map(str::to_owned),
        tracking: order.tracking.clone(),
        tracking_url: order.tracking_url.clone(),
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// How many of a parcel's latest steps its mails list.
const PARCEL_STEPS_TOLD: usize = 5;

/// A day (UTC) written out for a shopper who reads `language`: `1er mars
/// 2026` in French, `1. März 2026` in German, `1 maart 2026` in Dutch,
/// `1º marzo 2026` in Italian, `1 de marzo de 2026` in Spanish, and
/// `1 March 2026` otherwise.
fn long_date(at: u64, language: &str) -> String {
    const ENGLISH: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const FRENCH: [&str; 12] = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    const GERMAN: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    const DUTCH: [&str; 12] = [
        "januari",
        "februari",
        "maart",
        "april",
        "mei",
        "juni",
        "juli",
        "augustus",
        "september",
        "oktober",
        "november",
        "december",
    ];
    const ITALIAN: [&str; 12] = [
        "gennaio",
        "febbraio",
        "marzo",
        "aprile",
        "maggio",
        "giugno",
        "luglio",
        "agosto",
        "settembre",
        "ottobre",
        "novembre",
        "dicembre",
    ];
    const SPANISH: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    let (year, month, day) = timada_core::civil::civil_date(at);
    let index = (month.clamp(1, 12) - 1) as usize;
    match language {
        "fr" if day == 1 => format!("1er {} {year}", FRENCH[index]),
        "fr" => format!("{day} {} {year}", FRENCH[index]),
        "de" => format!("{day}. {} {year}", GERMAN[index]),
        "nl" => format!("{day} {} {year}", DUTCH[index]),
        "it" if day == 1 => format!("1º {} {year}", ITALIAN[index]),
        "it" => format!("{day} {} {year}", ITALIAN[index]),
        "es" => format!("{day} de {} de {year}", SPANISH[index]),
        _ => format!("{day} {} {year}", ENGLISH[index]),
    }
}

/// Mails the shopper the news `kind` (one of
/// [`ShopMailKind::PARCEL_MAILS`]) of one parcel of their order, with what
/// the carrier last said when it said it in the language the mail goes out
/// in: the shopper's when the shop mails in it, else the shop's default.
pub async fn send_parcel_news(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    kind: ShopMailKind,
    parcel: &ParcelState,
    link: Option<&str>,
) -> Result<()> {
    let language = order_mail_language(shop, kind, order);
    let told = ParcelAnswer::from(parcel.clone());
    let news = told
        .steps
        .last()
        .and_then(|step| told.wording_in(step, language))
        .map(str::to_owned);
    let vars = MailVars::ParcelNews(Box::new(ParcelNewsVars {
        kind,
        shop: shop_vars(cx, shop),
        order: order_vars(order, language),
        link: link.map(str::to_owned),
        parcel: ParcelVars {
            number: parcel.number.clone(),
            news,
            steps: told
                .steps
                .iter()
                .rev()
                .filter_map(|step| {
                    let text = told.wording_in(step, language)?.to_owned();
                    let date = (step.at > 0).then(|| long_date(step.at, language));
                    Some(ParcelStepVars { date, text })
                })
                .take(PARCEL_STEPS_TOLD)
                .collect(),
        },
    }));
    send_order_mail(cx, shop, order, &vars).await
}

/// The language `kind` goes out in for `order`: its wording's, so the
/// amounts and the days written out read as the sentences around them do.
fn order_mail_language<'a>(
    shop: &'a TenantState,
    kind: ShopMailKind,
    order: &'a OrderState,
) -> &'a str {
    shop.mail_language_for(kind, order.language.as_deref())
}

/// Sends one of the order's mails to its shopper, in their language.
async fn send_order_mail(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    vars: &MailVars,
) -> Result<()> {
    send_shop_mail(
        cx,
        shop,
        vars.kind(),
        &order.email,
        vars,
        order.language.as_deref(),
    )
    .await
}

/// Asks the buyer of a fulfilled order, from the shop, what they think of
/// `products` (the names of the ones not reviewed yet). `link` opens the
/// order's review forms on the storefront without signing in.
pub async fn send_review_request(
    cx: &Cx,
    shop: &TenantState,
    order: &OrderState,
    products: &[String],
    link: &str,
) -> Result<()> {
    let vars = MailVars::ReviewRequest(ReviewRequestVars {
        shop: shop_vars(cx, shop),
        order: ReviewOrderVars {
            reference: order.reference.clone(),
        },
        products: products.to_vec(),
        link: link.to_owned(),
        valid_days: REVIEW_LINK_TTL_SECS / (24 * 60 * 60),
    });
    send_shop_mail(
        cx,
        shop,
        ShopMailKind::ReviewRequest,
        &order.email,
        &vars,
        order.language.as_deref(),
    )
    .await
}

/// Mails, from the shop, the link that confirms `to` asked for its news.
/// `language` is the shopper's, as the storefront reported it.
pub async fn send_newsletter_confirmation(
    cx: &Cx,
    shop: &TenantState,
    to: &str,
    link: &str,
    language: Option<&str>,
) -> Result<()> {
    let vars = MailVars::NewsletterConfirmation(NewsletterConfirmationVars {
        shop: shop_vars(cx, shop),
        link: link.to_owned(),
        valid_days: CONFIRM_TTL_SECS / (24 * 60 * 60),
    });
    send_shop_mail(
        cx,
        shop,
        ShopMailKind::NewsletterConfirmation,
        to,
        &vars,
        language,
    )
    .await
}

/// A campaign of the shop's newsletter, as the merchant wrote it: its
/// subject, HTML and optional plain text, checked when saved.
pub struct CampaignCopy<'a> {
    pub subject: &'a str,
    pub html: &'a str,
    pub text: Option<&'a str>,
    /// What its links to the storefront say of where they come from, so
    /// the orders it brings count as a mail's.
    pub links: Option<crate::mail_links::LinkTag<'a>>,
}

impl CampaignCopy<'_> {
    /// `rendered` with its links to the storefront saying they come from
    /// this mail.
    fn tagged(&self, mut rendered: RenderedMail) -> RenderedMail {
        if let Some(links) = &self.links {
            rendered.html = links.html(&rendered.html);
            rendered.text = rendered.text.map(|text| links.text(&text));
        }
        rendered
    }
}

/// Renders a campaign for one subscriber, whose unsubscribe page is
/// `unsubscribe_url`, showing `new_products`.
pub fn render_campaign(
    cx: &Cx,
    shop: &TenantState,
    copy: &CampaignCopy<'_>,
    unsubscribe_url: &str,
    new_products: &[NewProductVars],
) -> anyhow::Result<RenderedMail> {
    let vars = MailVars::Newsletter(NewsletterVars {
        shop: shop_vars(cx, shop),
        unsubscribe_url: unsubscribe_url.to_owned(),
        new_products: new_products.to_vec(),
    });
    let mut rendered = render(copy.subject, copy.html, None, &vars)
        .map_err(|err| anyhow::anyhow!("campaign: {err}"))?;
    if let Some(text) = copy.text {
        rendered.text =
            Some(render_text(text, &vars).map_err(|err| anyhow::anyhow!("campaign text: {err}"))?);
    }
    Ok(copy.tagged(rendered))
}

/// The shop's sender for its marketing: the server it picked for it, never
/// the platform's. `None` when it picked none, and nothing may go out.
pub async fn marketing_sender(cx: &Cx, shop: &TenantState) -> anyhow::Result<Option<ShopSender>> {
    match context::<ShopMail>(cx).marketing_sender_of(shop).await {
        Ok(sender) => Ok(Some(sender)),
        Err(err) if err.is::<NoMarketingServer>() => Ok(None),
        Err(err) => Err(err),
    }
}

/// Mails a campaign to one subscriber through `sender` (the server the
/// shop picked for its marketing, see [`marketing_sender`]), with the
/// headers that let their mail client offer a one-click unsubscribe
/// (RFC 8058): a POST to `unsubscribe_url` takes them off the list.
pub async fn send_campaign(
    cx: &Cx,
    sender: &ShopSender,
    shop: &TenantState,
    to: &str,
    copy: &CampaignCopy<'_>,
    unsubscribe_url: &str,
    new_products: &[NewProductVars],
) -> Result<()> {
    let rendered = render_campaign(cx, shop, copy, unsubscribe_url, new_products)
        .map_err(topcoat::Error::from_anyhow)?;
    let headers = vec![
        (
            "List-Unsubscribe".to_owned(),
            format!("<{unsubscribe_url}>"),
        ),
        (
            "List-Unsubscribe-Post".to_owned(),
            "List-Unsubscribe=One-Click".to_owned(),
        ),
    ];
    send_rendered_via(cx, sender, to, rendered, headers).await
}

fn subject(purpose: ChallengePurpose) -> &'static str {
    match purpose {
        ChallengePurpose::Register => "Confirm your e-mail address for Timada",
        ChallengePurpose::SignIn => "Your Timada sign-in code",
        ChallengePurpose::ResetPassword => "Reset your Timada password",
    }
}

async fn code_mail(cx: &Cx, to: &str, purpose: ChallengePurpose, code: &str) -> Result<Mail> {
    let from = context::<MailSender>(cx).0.clone();
    // A `Register` code proves an address for a new account, or one added
    // to an account: the wording covers both.
    let intro = match purpose {
        ChallengePurpose::Register => "Enter this code to confirm your e-mail address:",
        ChallengePurpose::SignIn => "Enter this code to finish signing in:",
        ChallengePurpose::ResetPassword => "Enter this code to choose a new password:",
    };
    Ok(Mail::builder()
        .from(from)
        .to([Mailbox::new(to)?])
        .subject(subject(purpose))
        .html(
            cx,
            view! {
                <p>(intro)</p>
                <p style="font-size: 1.5rem; letter-spacing: 0.25rem;"><strong>(code)</strong></p>
                <p>"It is valid for 10 minutes."</p>
                <p>"If you did not ask for it, you can ignore this message."</p>
            },
        )
        .await?
        .build()?)
}

/// The variables of an automated mail: about `order` (with its page on the
/// storefront, `link`) when there is one, to a customer otherwise; every
/// one links to `unsubscribe_url`, the page that stops the shop's
/// automated mails.
pub fn automation_vars(
    cx: &Cx,
    shop: &TenantState,
    order: Option<(&OrderState, Option<String>)>,
    unsubscribe_url: &str,
    discount: Option<AutomationDiscountVars>,
) -> MailVars {
    // The merchant wrote the mail once, for every shopper: its amounts
    // are written as the shop's own language writes them.
    let language = shop.mail_default_language();
    let shop = shop_vars(cx, shop);
    let unsubscribe_url = unsubscribe_url.to_owned();
    match order {
        Some((order, link)) => MailVars::AutomationOrder(Box::new(AutomationOrderVars {
            shop,
            order: order_vars(order, language),
            link,
            unsubscribe_url,
            discount,
        })),
        None => MailVars::AutomationCustomer(AutomationCustomerVars {
            shop,
            unsubscribe_url,
            discount,
        }),
    }
}

/// The kind an automated mail is checked and rendered as.
pub fn automation_kind(about_an_order: bool) -> ShopMailKind {
    if about_an_order {
        ShopMailKind::AutomationOrder
    } else {
        ShopMailKind::AutomationCustomer
    }
}

/// Renders an automated mail for `vars`.
pub fn render_automated(copy: &CampaignCopy<'_>, vars: &MailVars) -> anyhow::Result<RenderedMail> {
    let mut rendered = render(copy.subject, copy.html, None, vars)
        .map_err(|err| anyhow::anyhow!("automated mail: {err}"))?;
    if let Some(text) = copy.text {
        rendered.text = Some(
            render_text(text, vars).map_err(|err| anyhow::anyhow!("automated mail text: {err}"))?,
        );
    }
    Ok(copy.tagged(rendered))
}

/// Mails an automated mail through `sender` (the server the shop picked for
/// its marketing, see [`marketing_sender`]), with the headers that let a
/// mail client offer a one-click stop (RFC 8058): a POST to
/// `unsubscribe_url` puts the address on the shop's opt-out list.
pub async fn send_automated(
    cx: &Cx,
    sender: &ShopSender,
    to: &str,
    rendered: RenderedMail,
    unsubscribe_url: &str,
) -> Result<()> {
    let headers = vec![
        (
            "List-Unsubscribe".to_owned(),
            format!("<{unsubscribe_url}>"),
        ),
        (
            "List-Unsubscribe-Post".to_owned(),
            "List-Unsubscribe=One-Click".to_owned(),
        ),
    ];
    send_rendered_via(cx, sender, to, rendered, headers).await
}

#[cfg(test)]
mod tests {
    use topcoat::context::Cx;
    use topcoat::mail::{Mailer, MemoryTransport};

    use super::*;

    #[test]
    fn a_day_is_written_out_as_the_language_writes_it() {
        // 2026-03-01 and 2026-03-15, at noon UTC.
        let (first, later) = (1_772_366_400, 1_773_576_000);
        for (language, firsts, laters) in [
            ("en", "1 March 2026", "15 March 2026"),
            ("fr", "1er mars 2026", "15 mars 2026"),
            ("de", "1. März 2026", "15. März 2026"),
            ("nl", "1 maart 2026", "15 maart 2026"),
            ("it", "1º marzo 2026", "15 marzo 2026"),
            ("es", "1 de marzo de 2026", "15 de marzo de 2026"),
            ("pt", "1 March 2026", "15 March 2026"),
        ] {
            assert_eq!(long_date(first, language), firsts);
            assert_eq!(long_date(later, language), laters);
        }
    }
    use crate::shop_mail::ShopMail;

    #[test]
    fn a_storefront_language_the_mails_do_not_follow_is_said() {
        let storefront = |others: &[&str], countries: &[&str]| timada_pages::ShopLanguages {
            main: "fr".to_owned(),
            others: others.iter().map(|code| (*code).to_owned()).collect(),
            countries: countries.iter().map(|code| (*code).to_owned()).collect(),
        };
        // The mails of a shop that never picked their languages follow the
        // storefront's: none is left out.
        let mut shop = acme();
        assert!(not_mailed_in(&shop, &storefront(&["de"], &[])).is_empty());
        assert_eq!(not_mailed_notice(&shop, &storefront(&["de"], &[])), None);
        shop.mail_languages = Some(timada_tenancy::MailLanguages {
            default: "fr".to_owned(),
            others: vec!["nl".to_owned()],
            ..Default::default()
        });
        // A country's wording counts as its language.
        let read_in = storefront(&["de", "nl"], &["en-gb", "fr-be"]);
        assert_eq!(not_mailed_in(&shop, &read_in), ["en", "de"]);
        assert_eq!(
            not_mailed_notice(&shop, &read_in).unwrap(),
            "Shoppers who read English or German are mailed in French: their sign-in code, their order's confirmation and their parcels' news. The mails have languages of their own, on the Mail page."
        );
        assert_eq!(
            not_mailed_notice(&shop, &storefront(&["nl"], &["fr-be"])),
            None
        );
    }

    fn acme() -> TenantState {
        TenantState {
            id: "t1".into(),
            name: "Acme Tea".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn the_code_reaches_the_address() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        send_code(&cx, "alice@example.com", ChallengePurpose::SignIn, "123456")
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to(), [Mailbox::new("alice@example.com").unwrap()]);
        assert_eq!(sent[0].subject(), "Your Timada sign-in code");
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        assert!(wire.contains("123456"), "{wire}");
        assert!(wire.contains("valid for 10 minutes"), "{wire}");
    }

    #[tokio::test]
    async fn the_shopper_code_comes_from_the_shop() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        send_shopper_code(&cx, "ada@example.com", &acme(), "654321", None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject(), "Your sign-in code for Acme Tea");
        assert_eq!(sent[0].from().name(), Some("Acme Tea"));
        assert_eq!(sent[0].from().address(), "no-reply@example.com");
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        assert!(wire.contains("654321"), "{wire}");
        assert!(!wire.contains("Timada"), "{wire}");
    }

    fn paid_order() -> OrderState {
        OrderState {
            id: "o1".into(),
            reference: "K7Q4-MZP2".into(),
            email: "ada@example.com".into(),
            shipping: timada_orders::ShippingAddress {
                name: "Ada Lovelace".into(),
                line1: "1 rue de la Paix".into(),
                line2: None,
                postal_code: "75002".into(),
                city: "Paris".into(),
                region: None,
                country: "FR".into(),
                phone: None,
            },
            note: Some("Leave it at the door".into()),
            lines: vec![timada_orders::OrderLine {
                name: "Mug".into(),
                variant_label: Some("Blue".into()),
                unit_amount_cents: 1250,
                quantity: 2,
                ..Default::default()
            }],
            currency: "EUR".into(),
            total_cents: 2250,
            discount: Some(timada_orders::OrderDiscount {
                code: "WELCOME".into(),
                subtotal_cents: 2500,
                amount_cents: 250,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn the_shipping_mail_carries_the_number_and_where_to_follow_it() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        let mut order = paid_order();
        order.tracking = Some("LP1, LP2".to_owned());
        send_order_shipped(&cx, &acme(), &order, Some("https://shop.example/orders/o1"))
            .await
            .unwrap();
        order.tracking_url = Some("https://carrier.example/LP1".to_owned());
        send_order_shipped(&cx, &acme(), &order, None)
            .await
            .unwrap();
        order.tracking = None;
        send_order_shipped(&cx, &acme(), &order, None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].subject(), "Shipped: your Acme Tea order K7Q4-MZP2");
        let number_only = String::from_utf8(sent[0].formatted()).unwrap();
        for part in ["LP1, LP2", "shop.example/orders/o1"] {
            assert!(
                number_only.contains(part),
                "missing {part:?} in {number_only}"
            );
        }
        // No tracking site of the shop's choosing: the order's page it is.
        assert!(!number_only.contains("Follow your parcel"), "{number_only}");
        let carrier = String::from_utf8(sent[1].formatted()).unwrap();
        assert!(carrier.contains("carrier.example/LP1"), "{carrier}");
        assert!(carrier.contains("Follow your parcel"), "{carrier}");
        let no_number = String::from_utf8(sent[2].formatted()).unwrap();
        assert!(no_number.contains("is on its way"), "{no_number}");
        assert!(!no_number.contains("Parcel number"), "{no_number}");
    }

    #[tokio::test]
    async fn the_order_confirmation_comes_from_the_shop() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        let order = paid_order();
        send_order_confirmation(&cx, &acme(), &order, Some("https://shop.example/orders/o1"))
            .await
            .unwrap();
        send_order_confirmation(&cx, &acme(), &order, None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].subject(), "Your Acme Tea order K7Q4-MZP2");
        assert_eq!(sent[0].to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(sent[0].from().name(), Some("Acme Tea"));
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        for part in [
            "K7Q4-MZP2",
            "Mug",
            "Blue",
            "WELCOME",
            "Ada Lovelace",
            "Leave it at the door",
        ] {
            assert!(wire.contains(part), "{part}: {wire}");
        }
        assert!(wire.contains("https://shop.example/orders/o1"), "{wire}");
        assert!(!wire.contains("Timada"), "{wire}");
        let wire = String::from_utf8(sent[1].formatted()).unwrap();
        assert!(!wire.contains("View your order"), "{wire}");
    }

    #[tokio::test]
    async fn the_review_request_links_to_the_order() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        send_review_request(
            &cx,
            &acme(),
            &paid_order(),
            &["Mug".to_owned(), "Teapot".to_owned()],
            "https://shop.example/reviews/t0k3n",
        )
        .await
        .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject(), "How was your Acme Tea order K7Q4-MZP2?");
        assert_eq!(sent[0].to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(sent[0].from().name(), Some("Acme Tea"));
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        for part in ["Mug", "Teapot", "https://shop.example/reviews/t0k3n"] {
            assert!(wire.contains(part), "{part}: {wire}");
        }
        assert!(!wire.contains("Timada"), "{wire}");
    }

    #[tokio::test]
    async fn a_shop_writes_its_own_plain_text() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        let mut template = worded("Order {{ order.reference }}", "<p>Thanks!</p>");
        template.text = Some("Plain thanks for {{ order.reference }} & {{ order.note }}".into());
        shop.mail_templates.insert(
            (ShopMailKind::OrderConfirmation.key().into(), "en".into()),
            template,
        );
        let mut broken = worded("Code", "<p>Your code: {{ code }}</p>");
        broken.text = Some(
            "{{ code }} {% for i in range(100000) %}{% for j in range(100000) %}.{% endfor %}{% endfor %}"
                .into(),
        );
        shop.mail_templates.insert(
            (ShopMailKind::ShopperCode.key().into(), "en".into()),
            broken,
        );
        let mut order = paid_order();
        order.note = Some("<b>fragile</b>".into());

        send_order_confirmation(&cx, &shop, &order, None)
            .await
            .unwrap();
        send_shopper_code(&cx, "ada@example.com", &shop, "654321", None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(
            sent[0].text(),
            Some("Plain thanks for K7Q4-MZP2 & <b>fragile</b>")
        );
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        let text = &wire[wire.find("text/plain").unwrap()..wire.find("text/html").unwrap()];
        assert!(text.contains("Plain thanks for K7Q4-MZP2"), "{wire}");
        // A plain-text part that fails sends the text derived from the HTML.
        assert!(
            sent[1]
                .text()
                .is_some_and(|text| text.contains("Your code: 654321"))
        );
        let wire = String::from_utf8(sent[1].formatted()).unwrap();
        let text = &wire[wire.find("text/plain").unwrap()..wire.find("text/html").unwrap()];
        assert!(text.contains("Your code: 654321"), "{wire}");
    }

    fn worded(subject: &str, html: &str) -> timada_tenancy::MailTemplate {
        timada_tenancy::MailTemplate {
            subject: subject.into(),
            html: html.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_shop_words_its_mails_its_own_way() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        shop.mail_templates.insert(
            (ShopMailKind::OrderConfirmation.key().into(), "en".into()),
            worded(
                "Merci ! Commande {{ order.reference }}",
                "<p>Bonjour, voici votre commande chez {{ shop.name }} :</p>\
                 {% for line in order.lines %}<p>{{ line.name }} ({{ line.quantity }})</p>{% endfor %}\
                 <p>Note : {{ order.note }}</p>",
            ),
        );
        let mut order = paid_order();
        order.note = Some("<script>alert(1)</script>".into());

        send_order_confirmation(&cx, &shop, &order, None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent[0].subject(), "Merci ! Commande K7Q4-MZP2");
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        assert!(wire.contains("Bonjour"), "{wire}");
        assert!(wire.contains("Mug (2)"), "{wire}");
        let html = &wire[wire.find("text/html").unwrap()..];
        assert!(!html.contains("<script>"), "{wire}");
        assert!(html.contains("&lt;script&gt;"), "{wire}");
    }

    #[tokio::test]
    async fn a_template_that_fails_sends_the_built_in_mail() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        let mut template = worded("Order", "<p>{{ order.billing_address.city }}</p>");
        template.text = Some("Plain order {{ order.reference }}".into());
        shop.mail_templates.insert(
            (ShopMailKind::OrderConfirmation.key().into(), "en".into()),
            template,
        );

        send_order_confirmation(&cx, &shop, &paid_order(), None)
            .await
            .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 1, "the mail is not lost");
        assert_eq!(sent[0].subject(), "Your Acme Tea order K7Q4-MZP2");
        // The merchant's plain text does not go with the built-in HTML.
        assert!(
            sent[0]
                .text()
                .is_some_and(|text| !text.contains("Plain order"))
        );
    }

    #[tokio::test]
    async fn a_confirmation_says_when_taxes_are_asked_for_at_delivery() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        shop.mail_languages = Some(timada_tenancy::MailLanguages {
            default: "en".into(),
            others: vec!["de".into()],
            ..Default::default()
        });
        let mut german = paid_order();
        german.language = Some("de".into());
        send_order_confirmation(&cx, &shop, &paid_order(), None)
            .await
            .unwrap();
        send_order_confirmation_saying(&cx, &shop, &paid_order(), None, true)
            .await
            .unwrap();
        send_order_confirmation_saying(&cx, &shop, &german, None, true)
            .await
            .unwrap();

        let sent = transport.sent();
        let html = |mail: usize| {
            sent[mail]
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default()
        };
        assert!(!html(0).contains("customs duty"), "{}", html(0));
        assert!(
            html(1).contains(
                "VAT and customs duty on this order are asked for when the parcel is delivered"
            ),
            "{}",
            html(1)
        );
        assert!(html(2).contains("Mehrwertsteuer und Zoll"), "{}", html(2));
    }

    #[tokio::test]
    async fn a_shopper_gets_the_mail_in_their_language() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        shop.mail_languages = Some(timada_tenancy::MailLanguages {
            default: "en".into(),
            others: vec!["fr".into()],
            ..Default::default()
        });
        let kind = ShopMailKind::OrderConfirmation;
        shop.mail_templates.insert(
            (kind.key().into(), "en".into()),
            worded("Thanks for {{ order.reference }}", "<p>Thanks</p>"),
        );
        shop.mail_templates.insert(
            (kind.key().into(), "fr".into()),
            worded("Merci pour {{ order.reference }}", "<p>Merci</p>"),
        );
        let in_language = |language: Option<&str>| {
            let mut order = paid_order();
            order.language = language.map(str::to_owned);
            order
        };

        // Theirs; the default's when theirs is not one of the shop's, or
        // unknown.
        send_order_confirmation(&cx, &shop, &in_language(Some("fr")), None)
            .await
            .unwrap();
        send_order_confirmation(&cx, &shop, &in_language(Some("de")), None)
            .await
            .unwrap();
        send_order_confirmation(&cx, &shop, &in_language(None), None)
            .await
            .unwrap();
        // Worded in French only: the built-in English for everyone else.
        shop.mail_templates
            .remove(&(kind.key().to_owned(), "en".to_owned()));
        send_order_confirmation(&cx, &shop, &in_language(Some("fr")), None)
            .await
            .unwrap();
        send_order_confirmation(&cx, &shop, &in_language(None), None)
            .await
            .unwrap();

        let subjects: Vec<_> = transport
            .sent()
            .iter()
            .map(|mail| mail.subject().to_owned())
            .collect();
        assert_eq!(
            subjects,
            [
                "Merci pour K7Q4-MZP2",
                "Thanks for K7Q4-MZP2",
                "Thanks for K7Q4-MZP2",
                "Merci pour K7Q4-MZP2",
                "Your Acme Tea order K7Q4-MZP2",
            ]
        );
    }

    #[test]
    fn an_order_s_amounts_follow_the_language() {
        let mut order = paid_order();
        order.shipping_charge = Some(timada_orders::OrderShipping {
            method_id: "m1".into(),
            name: "Colissimo".into(),
            amount_cents: 490,
        });
        for (language, line, discount, shipping, total) in [
            ("en", "€25.00", "€2.50", "€4.90", "€22.50"),
            ("fr", "25,00€", "2,50€", "4,90€", "22,50€"),
            (
                "de",
                "25,00\u{a0}€",
                "2,50\u{a0}€",
                "4,90\u{a0}€",
                "22,50\u{a0}€",
            ),
            (
                "nl",
                "€\u{a0}25,00",
                "€\u{a0}2,50",
                "€\u{a0}4,90",
                "€\u{a0}22,50",
            ),
        ] {
            let vars = order_vars(&order, language);
            assert_eq!(vars.lines[0].amount, line, "{language}");
            assert_eq!(vars.subtotal, line, "{language}");
            assert_eq!(vars.discount.unwrap().amount, discount, "{language}");
            assert_eq!(vars.shipping_method.unwrap().amount, shipping, "{language}");
            assert_eq!(vars.total, total, "{language}");
        }
    }

    #[tokio::test]
    async fn a_mail_writes_its_amounts_as_the_language_it_goes_out_in() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));
        let mut shop = acme();
        shop.mail_languages = Some(timada_tenancy::MailLanguages {
            default: "en".into(),
            others: vec!["de".into(), "nl".into(), "pt".into()],
            ..Default::default()
        });
        let in_language = |language: Option<&str>| {
            let mut order = paid_order();
            order.language = language.map(str::to_owned);
            order
        };
        let kind = ShopMailKind::OrderConfirmation;

        // The built-in wording: the shopper's language when the shop mails
        // in it, the shop's default otherwise.
        for language in [Some("de"), Some("it"), None] {
            send_order_confirmation(&cx, &shop, &in_language(language), None)
                .await
                .unwrap();
        }
        // The merchant worded the default language only: a German reader
        // still gets the built-in German, and a Portuguese one, whose
        // language the build has no wording for, the merchant's English,
        // its amounts written as it is.
        let total = "Total {{ order.total }}";
        shop.mail_templates.insert(
            (kind.key().into(), "en".into()),
            worded(total, "<p>Thanks</p>"),
        );
        for language in ["de", "pt"] {
            send_order_confirmation(&cx, &shop, &in_language(Some(language)), None)
                .await
                .unwrap();
        }
        // Worded in Dutch as well.
        shop.mail_templates.insert(
            (kind.key().into(), "nl".into()),
            worded(total, "<p>Bedankt</p>"),
        );
        send_order_confirmation(&cx, &shop, &in_language(Some("nl")), None)
            .await
            .unwrap();

        let sent = transport.sent();
        // The text derived from the HTML holds plain spaces.
        let text = |mail: usize| sent[mail].text().unwrap_or_default().replace('\u{a0}', " ");
        assert!(text(0).contains("22,50 €"), "{}", text(0));
        assert!(text(1).contains("€22.50"), "{}", text(1));
        assert!(text(2).contains("€22.50"), "{}", text(2));
        assert_eq!(sent[3].subject(), "Ihre Bestellung K7Q4-MZP2 bei Acme Tea");
        assert!(text(3).contains("22,50 €"), "{}", text(3));
        assert_eq!(sent[4].subject(), "Total €22.50");
        // A subject keeps no non-breaking space.
        assert_eq!(sent[5].subject(), "Total € 22,50");
    }

    #[tokio::test]
    async fn the_invitation_carries_the_link() {
        let transport = MemoryTransport::new();
        let cx = Cx::new()
            .with(Mailer::new(transport.clone()))
            .with(MailSender("Timada <no-reply@example.com>".parse().unwrap()))
            .with(ShopMail::new(None, false));

        send_invitation(
            &cx,
            "bob@example.com",
            "Acme",
            "Ada",
            "Support",
            "https://timada.localhost/invitations/t0k3n",
        )
        .await
        .unwrap();

        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject(), "You are invited to join Acme on Timada");
        let wire = String::from_utf8(sent[0].formatted()).unwrap();
        assert!(wire.contains("/invitations/t0k3n"), "{wire}");
        assert!(wire.contains("Ada"), "{wire}");
        assert!(wire.contains("Support"), "{wire}");
    }
}
