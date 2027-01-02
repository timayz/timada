# Text drafts

Two hundred products and twenty categories each need a name, a description
and what search engines show, written for the keyword they are to be found
by. An imported product arrives with its supplier's text, which cannot be
published as it is. The writer drafts those texts with a model; a person
corrects and approves them. Nothing a model wrote is ever published by
itself: a draft is a [proposal](proposals.md).

The domain lives in `crates/writer` (`timada-writer`); the model, the saga
that asks it and the pages, in `dashboard/src/writer/` and
`dashboard/src/app/t/slug/writer/`.

## Setting it up

```toml
[writer]
key = "…"                    # TIMADA__WRITER__KEY in production
# model = "claude-opus-5-5"
# input_usd_per_mtok = 4.0   # what the model's maker charges; set with `model`
# output_usd_per_mtok = 20.0
# daily_usd_per_shop = 5.0
# daily_usd = 50.0
```

Without a key the feature is off: no page offers it and nothing is called.

The model is Anthropic's Claude, behind the `TextWriter` trait
(`dashboard/src/writer/mod.rs`), which is all the rest of the code knows:
another vendor is another implementation of `write(&Ask) -> Answer` and
`translate(&Translate) -> Translated`. The
one there is (`claude.rs`) makes one `POST /v1/messages` per draft and asks
for the answer as JSON of a fixed shape, so there is nothing to pick apart.
A request the model's safeguards decline is run again by Anthropic on
another of its models where the configured model takes that parameter
(`fallbacks`).

## What a draft is asked from

| Given to the model | Where it comes from |
|---|---|
| The search to write for | Typed with the request; the product's or the category's own name otherwise |
| The language | The shop's main language (`/t/{slug}/languages`); the one the name is written in when the shop never said |
| What the subject says now | Its name, description and search-engine texts: for an imported product, the supplier's wording |
| Facts | A product's brand, its facts table, and the values of its options, as a shopper reads them |
| What a category holds | The categories right below it and a dozen of its products, by name |
| The shop's tone, and what never to claim | The brief on `/t/{slug}/writer`, set by members with `products:manage` |
| The most characters each text may be | The limits the catalog enforces (`core::seo` for the search-engine texts) |

The model is told to use only these, and to write without a fact rather
than supply one.

A product gets a name, a description, a search-engine title and a
search-engine description. A category gets the last three: its name is the
keyword it was made for, and stays the merchant's.

## From request to proposal

```
Requested ──► Started ──► Drafted (the proposal's id, the cost, what to check)
     │            └─────► Failed (why)
     └──────────────────► Failed
```

1. A member with `proposals:prepare` who sees the catalog asks: "Draft the
   texts" on a product's or a category's page, the ticked rows of the
   products list, or a whole category from the writer's page (fifty
   products a click). Each is one `Draft::Requested`; the page answers at
   once.
2. The saga `timada-dashboard/text-drafts` sees the request on every node
   of the work group. The first to write `Started` makes the call; the
   others leave it.
3. Room is held in the day's spending for the most the call may cost. A
   call that would pass the shop's cap or the platform's is not made, and
   the draft fails saying which and when it frees.
4. The model answers. What the call cost is charged in the hold's place.
5. The draft is checked against the shop's data (below) and prepared as a
   proposal, under the name of the member who asked and the source
   `writer`. The draft records the proposal, the cost and what to check.

A draft that fails (no writer, a cap, the model unavailable or declining, a
text the catalog would refuse, a product deleted meanwhile) says why on the
writer's page; the member asks again. A node that stops between `Started`
and the outcome leaves the draft there: it stops counting as on its way
after ten minutes.

## Facts are not invented

The prompt forbids stating a fact the request did not give. That is an
instruction, not a guarantee, so each draft is also checked
(`timada_writer::facts::unfounded`):

- every **figure** in the draft must appear in what the shop holds of the
  subject. `30 cm` in a draft when no `30` is in the name, the description,
  the facts or the options is listed, with its unit;
- every word of a short list of **materials and claims** (leather, cotton,
  steel, waterproof, certified, warranty…, in French and in English) that
  the draft uses and the data does not is listed.

What is listed goes on the draft and into the proposal's reason: "To check,
not found in the shop's data: 30 cm, cuir." The member who approves reads
it before the text.

The check is a net, not a proof. It does not judge whether a fact is true,
and a fact worded outside the list (a plug type, a compatibility) is not
caught. The person approving is the guarantee; the list tells them where to
look first.

## Declared as written by a machine

When a proposal from the writer is applied to a product, the product is
marked as having an AI-written name, description or both
(`declare_ai_writing`), which is what makes the shopping feed send
`structured_title` and `structured_description` as Merchant Center asks.
The marks are on the product's *Shopping feed* tab, where the merchant can
take them off after rewriting a text by hand.

A translation says the same of itself, language by language
(`timada-catalog/TranslationWriting`, a stream beside the translation's:
a storefront built before it reads the translation's whole): a product
translation the writer drafted, or an agent proposed, is marked for the
name and the description the proposal words, before the texts themselves
are written, in the same command. A feed in that
language declares what it reads from the translation as the translation
says, and what it leaves to the main language as the product says. The two
boxes are on each language's card of the product's *Translations* tab.

A draft an agent asked for (`draft_text`, see
[the MCP server](mcp.md#what-spends)) says so: `Requested.through` names
the agent's key, the proposal's source reads `writer, agent {label}`, and
it is declared as written by a machine all the same
(`timada_writer::is_writer_source`).

## Translations

Opening a country is mostly translation. The writer drafts what a product,
a category, a page or an article says in one of the shop's **other**
languages, as a [translation's proposal](proposals.md#translations).

It is asked from a thing's translations page (« Draft a translation »: a
language, and a search when the member wants one; a country's own wording,
`en-gb`, is not offered there, the writer words languages), from the writer's page
for the products of a category, fifty a click, or by an agent
(`draft_translation`). The request is a `Draft` like any other: its kind
is the proposal's (`product_translation`, …) and its subject the thing and
the language (`{id}:{language}`).

| Given to the model | Where it comes from |
|---|---|
| The texts to word | What the thing says in the main language **where its translation says nothing**: name or title, description, text, summary, search-engine texts, a category's questions, a product's picture texts. What is translated already is left alone |
| An address | Asked for when the thing has an address of its own and none in the language yet: the search itself, not a rendering of the name |
| The search to write for | Typed with the request; otherwise the model picks the one that names the thing among the searches below, and says which |
| What people there search | The keywords of [the study the shop goes by](keywords.md) in that language, the most searched first: forty main ones and twenty of the long tail, with their searches a month. None when no study is linked for the language |
| The shop's tone, and what never to claim | The brief, as for any draft |
| The most characters each text may be | The limits the catalog and the pages enforce |

The model is told to write what a shop of that country would write, with
the words its shoppers type, and to keep every figure, unit, brand and
model name of the original and add none.

The proposal says which search the texts were written for (in its reason
and as a fact beside its changes), and the study the searches were read
from. Its fact check is narrower than a draft's: the **figures** of the
translation that its original does not give. The list of materials and
claims is French and English, and a translation names them in its own
language.

A thing that says everything in the language already is not sent to the
model and costs nothing: the draft ends saying so. To have one text
written again, empty it on the translations page first. Texts of more than
24,000 characters together are not drafted in one call, nor is one text of
more than 15,000: a proposal carries 20,000 characters in a field, and a
language may say the same in more. Both are refused before the model is
asked, so they cost nothing.

A call that was paid for and gave nothing that could be kept (an answer
the shop refuses, a text longer than its field) ends the draft as failed
**with what it cost**. A category's batch passes such a product over for a
day, as it does one that was drafted: asking again is a person's choice,
on the product itself.

A translated name or description the writer drafted is declared as written
by a machine in that language's feed once its proposal is applied (see
[Declared as written by a machine](#declared-as-written-by-a-machine)).

## The seeds of a study, for another country (#1208)

A niche study made again for another country asks its owner what that country
searches, seed by seed: a word-for-word rendering is not what a country types, so
nothing is translated. With twenty seeds in a language the owner does not read, the
form stayed empty. Where the language differs and the platform has a writer, the form
offers *Draft the seeds in …* (`POST /research/{study}/seed_drafts`): one call for the
whole list (`TextWriter::seeds`), asked for what a shopper there would type for each
thing, as people type it, and not the dictionary's word. The sentence beside the button
says the most the call may cost before it is made. The answer fills the inputs in place
of what they held, and the page says they are a machine's drafts, how many of the seeds
were drafted and what the call cost; a seed the writer found nothing for stays empty.

Nothing is fetched from the keyword source on a draft, and no study is started: the
owner checks each seed, corrects it or empties it, and starts the study as before. An
agent gets the same draft from `fetch_keywords` with `country_of`, a country and a
language, and no `seeds`: it answers each seed drafted with the one it stands for,
fetches nothing, and is called again with the seeds once checked.

The call counts in the day's spending as the other drafts do: to the shop the study is
linked to, and to its owner when it is linked to none (a study belongs to its user),
each within `writer.daily_usd_per_shop`, and within the platform's cap. No draft is
kept: asked again, it is paid again.

## What it costs

Every call is paid by the platform's account. A day (UTC) has two caps:

| Setting | Caps |
|---|---|
| `writer.daily_usd_per_shop` | What one shop's drafts may cost |
| `writer.daily_usd` | What every shop's drafts may cost together |

A call's cost is reckoned from the tokens the model says it read and wrote,
at the two prices in the configuration: the API reports tokens, not
dollars, so the prices have to be set with the model. A draft comes to a
few cents with the default model.

Room is held before each call at the most it may cost (16,000 tokens each
way, 0.384 USD at the default prices), so a cap is never passed and the
last calls before it are refused while a little of it is left. The day is
one stream in the platform's tenant (`SpendDay`), written against the
version read, so the count holds over a cluster. A call the model declined
is charged what it cost; one that never got an answer is not.

The writer's page shows what the shop spent today. A request re-run on
Anthropic's fallback model is priced as the configured model's, which is
close enough for a cap and not an invoice.
