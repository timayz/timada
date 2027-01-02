import { expect, test, type Page } from "@playwright/test";
import { FakeDataforseo, MARTINIQUE_CODE, keywordsFor, sitesFor, smallMarketKeywordsFor } from "./dataforseo";
import { registerWithEmail, uniqueEmail } from "./email";
import { ADMIN_STATE } from "./fixtures";
import { createTenant, uniqueTenant } from "./tenants";
import { FakeWriter, seedThere } from "./writer";

// A niche study, end to end against a stand-in for the keyword source
// (dataforseo.ts): a user starts one from a few seed keywords, asks for the
// keywords, which are fetched off the page, and reads them back. A fetch the
// source refuses says why on the study; a study is its owner's only.
//
// Every call is paid by the platform: a user's day is capped (config/e2e.toml
// leaves room for three calls), a seed fetched before answers whoever asks
// for it again without a call, and root reads what each user spent. The
// seeds carry a tag of their own, so a run never reuses another's fetches.
//
// A study is scored from its keywords and from what its owner says of it:
// the page gives the verdict with the tests behind it, what one sale leaves,
// the keywords by what the score made of each, and the owner corrects it
// (a word excluded, a keyword dropped or brought back) without a fetch. The
// list sets the studies side by side.
//
// Who holds the first results of the main keywords is searched off the page
// too, one paid search a keyword: the page lists the sites found, the owner
// marks each as a specialist shop or a generalist, and the competition test
// follows. A mark is the user's: the next study knows it.
//
// The kept keywords are what a shop's categories are named after: the owner
// builds a tree from them by hand, parents, children and keywords parked
// for later, and the page says what stands between it and its creation.
// The tree is then created as draft categories, off the page: in a shop
// made from the study, or in one of the owner's, where an address already
// taken is said before anything is created.

// A keyword of the list opens a look at what is searched around it, without
// a study of its own: fetched off the page as a seed is, read on its own
// page and out of the score, a keyword of it opening the next look. A look
// is forgotten, or taken into the study as a seed with the keywords it has.

/// Waits on the study's page until the seed's fetch stands at `status`.
async function seedStands(page: Page, seed: string, status: string) {
  await expect(page.locator(`[data-seed="${seed}"]`)).toHaveAttribute("data-seed-status", status, { timeout: 20_000 });
}

/// Waits on the study's page until it lists `count` keywords: the list comes
/// from the read model, a moment behind the study's own stream.
async function keywordsListed(page: Page, count: number) {
  await expect(page.locator("[data-keyword]")).toHaveCount(count, { timeout: 20_000 });
}

/// Waits on the study's page until it says the user's fetches cost `micros`
/// (millionths of a dollar) today.
async function spentToday(page: Page, micros: number) {
  await expect(page.locator("[data-spent-today]")).toHaveAttribute("data-spent-today", `${micros}`, { timeout: 15_000 });
}

test("a user studies a niche from its keywords", async ({ page, browser }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const cats = `arbre à chat ${tag}`;
  const refusedSeed = `refused niche ${tag}`;
  const scratcher = `griffoir ${tag}`;
  const callsFor = (seed: string) => source.calls.filter((call) => call.keyword === seed).length;
  try {
    const researcher = uniqueEmail("researcher");
    await registerWithEmail(page, researcher);
    await page.getByRole("link", { name: "Research", exact: true }).click();
    await expect(page).toHaveURL(/\/research$/);
    await expect(page.getByText("No study yet")).toBeVisible();

    // Started from two seeds, in a country and a language the source covers.
    await page.getByRole("link", { name: "Start a study" }).click();
    const name = `Cat trees ${Date.now()}`;
    await page.getByLabel("Name").fill(name);
    await page.getByLabel("Seed keywords, one a line").fill(`Arbre à  Chat ${tag}\n${refusedSeed}\n`);
    await expect(page.getByLabel("Searched in")).toHaveValue("FR:fr");
    await expect(page.getByLabel("Searched in").locator("option")).toHaveText(["France · French", "United States · English"]);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    await expect(page.locator("[data-study-name]")).toHaveText(name);
    const studyUrl = page.url().split("?")[0];

    // Nothing is fetched until asked for.
    await expect(page.locator("[data-seed]")).toHaveCount(2);
    await expect(page.locator(`[data-seed="${cats}"]`)).toHaveAttribute("data-seed-status", "never");
    await expect(page.locator("[data-keyword]")).toHaveCount(0);
    expect(source.calls).toHaveLength(0);

    await page.getByRole("button", { name: "Fetch the keywords of 2 seeds" }).click();
    await expect(page.getByRole("status")).toContainText("The keywords are being fetched.");
    await seedStands(page, cats, "fetched");
    await seedStands(page, refusedSeed, "failed");
    expect(source.calls).toContainEqual({ keyword: cats, locationCode: 2250, languageCode: "fr" });

    // What the source refused says why, and may be asked again.
    const refused = page.locator(`[data-seed="${refusedSeed}"]`);
    await expect(refused.locator("[data-seed-error]")).toContainText("The keyword source refused: Insufficient Funds.");
    await expect(refused.getByRole("button", { name: "Try again" })).toBeVisible();
    await expect(page.locator(`[data-seed="${cats}"] [data-seed-keywords]`)).toHaveText("5");
    // What the call cost counts to the user's day; the refused one cost
    // nothing.
    await spentToday(page, 12480);
    await expect(page.locator("[data-spent-today]")).toContainText("$0.0125 today (UTC), of the $0.16 a day may cost");

    // The keywords read back, the most searched first, a missing figure
    // left empty.
    await keywordsListed(page, 5);
    const expected = keywordsFor(cats);
    await expect(page.locator("[data-keyword]").first()).toHaveAttribute("data-keyword", expected[0].keyword);
    const first = page.locator(`[data-keyword="${expected[0].keyword}"]`);
    await expect(first.locator("[data-volume]")).toHaveText("12100");
    await expect(first.locator("[data-cpc]")).toHaveText("$0.42");
    await expect(first.locator("[data-difficulty]")).toHaveText("38");
    await expect(first.locator("[data-intent]")).toHaveText("commercial");
    const unpriced = page.locator(`[data-keyword="${expected[4].keyword}"]`);
    await expect(unpriced.locator("[data-cpc]")).toHaveText("–");
    await expect(unpriced.locator("[data-difficulty]")).toHaveText("–");

    // A seed added later is fetched on its own.
    const addSeed = async (seed: string, typed = seed) => {
      await page.getByLabel("A seed keyword to add").fill(typed);
      await page.getByRole("button", { name: "Add the seed" }).click();
      await expect(page.getByRole("status")).toContainText("Seed added.");
      await page.locator(`[data-seed="${seed}"]`).getByRole("button", { name: "Fetch", exact: true }).click();
    };
    await addSeed(scratcher, `Griffoir ${tag}`);
    await seedStands(page, scratcher, "fetched");
    await keywordsListed(page, 10);

    // A seed just fetched is not offered again: asked for, it would be
    // answered with the keywords it has.
    await expect(page.locator(`[data-seed="${cats}"]`).getByRole("button")).toHaveCount(0);
    await expect(page.locator(`[data-seed="${refusedSeed}"]`).getByRole("button", { name: "Try again" })).toBeVisible();

    // The third call is the last the user's day has room for: the page
    // says which cap is reached and when it frees, and the next fetch is
    // refused before the source is asked.
    const litter = `litière ${tag}`;
    const bowl = `gamelle ${tag}`;
    await addSeed(litter);
    await seedStands(page, litter, "fetched");
    await spentToday(page, 37440);
    const capped = page.locator('[data-spend-capped="user"]');
    await expect(capped).toContainText("You have reached the $0.16 keyword research may cost you in a day. It frees on");
    await expect(capped).toContainText("00:00:00 UTC");
    await expect(capped).toContainText("A seed fetched in the last 30 days is still answered.");
    await addSeed(bowl);
    await seedStands(page, bowl, "failed");
    await expect(page.locator(`[data-seed="${bowl}"] [data-seed-error]`)).toContainText(
      "You have reached the $0.16 keyword research may cost you in a day. It frees on",
    );
    expect(callsFor(bowl)).toBe(0);
    expect(callsFor(cats)).toBe(1);
    await keywordsListed(page, 15);

    await page.getByLabel("Name").fill(`${name} bis`);
    await page.getByRole("button", { name: "Rename" }).click();
    await expect(page.getByRole("status")).toContainText("Study renamed.");
    await expect(page.locator("[data-study-name]")).toHaveText(`${name} bis`);

    // The list counts its keywords.
    await page.goto("/research");
    await expect(page.locator(`[data-study="${name} bis"] [data-study-keywords]`)).toHaveText("15", { timeout: 15_000 });

    // Nobody else opens it, or sees it in their list.
    const stranger = await (await browser.newContext()).newPage();
    await registerWithEmail(stranger, uniqueEmail("stranger"));
    expect((await stranger.goto(studyUrl))?.status()).toBe(404);
    await stranger.goto("/research");
    await expect(stranger.getByText("No study yet")).toBeVisible();

    // The same seed, country and language asked by someone else is
    // answered with the keywords already fetched: no call, no cost.
    await stranger.getByRole("link", { name: "Start a study" }).click();
    await stranger.getByLabel("Name").fill(`Same niche ${tag}`);
    await stranger.getByLabel("Seed keywords, one a line").fill(cats);
    await stranger.getByRole("button", { name: "Start the study" }).click();
    await expect(stranger.getByRole("status")).toContainText("Study started.");
    await stranger.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(stranger, cats, "fetched");
    await keywordsListed(stranger, 5);
    expect(callsFor(cats)).toBe(1);
    await spentToday(stranger, 0);

    // Root reads what the day and the month cost, by user.
    const admin = await (await browser.newContext({ storageState: ADMIN_STATE })).newPage();
    await admin.goto("/");
    await admin.getByRole("link", { name: "Research spend" }).click();
    await expect(admin).toHaveURL(/\/admin\/research$/);
    const spender = admin.locator("[data-spend-user]", { hasText: researcher });
    await expect(spender.locator("[data-spend-user-day]")).toHaveAttribute("data-spend-user-day", "37440", { timeout: 15_000 });
    await expect(spender.locator("[data-spend-user-day]")).toHaveText("$0.0374 of $0.16");
    await expect(spender.locator("[data-spend-user-month]")).toHaveAttribute("data-spend-user-month", "37440");
    expect((await stranger.goto("/admin/research"))?.status()).toBe(403);

    // Deleted, it is gone.
    await page.goto(studyUrl);
    await page.getByRole("button", { name: "Delete the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study deleted.");
    await page.goto("/research");
    await expect(page.getByText("No study yet")).toBeVisible({ timeout: 15_000 });
    expect((await page.goto(studyUrl))?.status()).toBe(404);
  } finally {
    await source.stop();
  }
});

/// Waits on the study's page until the test `key` of its verdict stands at
/// `state`: what the keywords come to is the read model's, a moment behind.
async function testStands(page: Page, key: string, state: string) {
  await expect(page.locator(`[data-test="${key}"]`)).toHaveAttribute("data-test-state", state, { timeout: 20_000 });
}

/// Opens one of the keyword lists and waits until it holds `keywords`, the
/// most searched first.
async function listHolds(page: Page, list: RegExp, keywords: string[]) {
  await page.getByRole("navigation", { name: "Keyword lists" }).getByRole("link", { name: list }).click();
  await expect(page.locator("[data-keyword]")).toHaveCount(keywords.length, { timeout: 20_000 });
  for (const [at, keyword] of keywords.entries()) {
    await expect(page.locator("[data-keyword]").nth(at)).toHaveAttribute("data-keyword", keyword, { timeout: 20_000 });
  }
}

test("a study is scored, corrected by its owner and compared", async ({ page, browser }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `griffoir ${tag}`;
  const cheap = `${seed} pas cher`;
  const best = `meilleur ${seed}`;
  try {
    await registerWithEmail(page, uniqueEmail("scorer"));
    await page.goto("/research/new");
    const name = `Scratchers ${Date.now()}`;
    await page.getByLabel("Name").fill(name);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const studyUrl = page.url().split("?")[0];

    // Nothing fetched, nothing said: every test waits.
    await expect(page.locator("[data-verdict]")).toHaveAttribute("data-verdict", "incomplete");
    await expect(page.locator('[data-test-state="not_checked"]')).toHaveCount(6);
    await expect(page.locator("[data-sale-unknown]")).toBeVisible();

    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await keywordsListed(page, 5);

    // The fetch scored it: two main keywords are not three. The seed's own
    // is too difficult, two ask a question.
    await testStands(page, "main_keywords", "failed");
    await expect(page.locator("[data-verdict]")).toHaveAttribute("data-verdict", "no_go");
    await expect(page.locator('[data-test="main_keywords"] [data-test-numbers]')).toContainText("2 kept");
    await expect(page.locator('[data-test="margin"]')).toHaveAttribute("data-test-state", "not_checked");
    await listHolds(page, /^Main/, [cheap, best]);
    await listHolds(page, /^Informational/, [`${seed} avis`, `fabriquer un ${seed}`]);
    await listHolds(page, /^Too difficult/, [seed]);

    // Brought back by hand, it is kept whatever its difficulty.
    await page.locator(`[data-keyword="${seed}"]`).getByRole("button", { name: "Bring back" }).click();
    await expect(page.getByRole("status")).toContainText("Keyword brought back.");
    await expect(page).toHaveURL(/list=too_difficult/);
    await listHolds(page, /^Main/, [seed, cheap, best]);
    await testStands(page, "main_keywords", "passed");
    await testStands(page, "long_tail", "failed");

    // What the owner says of the niche scores it again; no call is made.
    const calls = source.calls.length;
    await page.getByLabel("Average price, VAT included").fill("60");
    await page.getByLabel("Supplier's cost").fill("15");
    await page.getByLabel("Sending a parcel").fill("4");
    await page.getByLabel("At the border").fill("5");
    await page.getByLabel("VAT in the price, in %").fill("20");
    await page.getByLabel("Fixed costs, for each sale").fill("1");
    await page.getByLabel("Payment fee, in % of the price").fill("1.5");
    await page.getByLabel("Payment fee, for each payment").fill("0.25");
    await page.getByLabel("Words to exclude, one a line").fill("Pas  cher\n");
    await page.getByLabel("Good products found at the supplier").fill("240");
    await page.getByRole("button", { name: "Save and score again" }).click();
    await expect(page.getByRole("status")).toContainText("Saved: the study is scored again.");

    // One sale, line by line: read from the study's own stream, at once.
    await expect(page.locator('[data-sale-line="margin"]')).toContainText("23.85");
    await expect(page.locator('[data-sale-line="break-even"]')).toHaveText("2.52");
    await expect(page.locator('[data-sale-line="needed"]')).toContainText("194.67");
    await expect(page.locator('[data-sale-line="highest-cpc"]')).toHaveText("0.308 EUR");
    await expect(page.locator('[data-test="margin"]')).toHaveAttribute("data-test-state", "passed");
    await expect(page.locator('[data-test="supplier_products"]')).toHaveAttribute("data-test-state", "passed");
    await expect(page.locator('[data-test="no_specialist"]')).toHaveAttribute("data-test-state", "not_checked");
    await expect(page.locator("[data-cpc-converted]")).toBeVisible();
    await expect(page.getByLabel("Words to exclude, one a line")).toHaveValue("Pas cher");
    await expect(page.getByLabel("Average price, VAT included")).toHaveValue("60.00");

    // The excluded word drops its keyword; the kept ones say what a click
    // is worth against the sale.
    await listHolds(page, /^Excluded/, [cheap]);
    await listHolds(page, /^Main/, [seed, best]);
    const bestRow = page.locator(`[data-keyword="${best}"]`);
    await expect(bestRow.locator("[data-ratio]")).toHaveText("109.09");
    await expect(bestRow.locator("[data-channel]")).toHaveAttribute("data-channel", "seo_only");
    await testStands(page, "price_per_click", "failed");

    // Dropped from its row, then brought back.
    await bestRow.getByRole("button", { name: "Drop" }).click();
    await expect(page.getByRole("status")).toContainText("Keyword dropped.");
    await listHolds(page, /^Excluded/, [cheap, best]);
    await page.locator(`[data-keyword="${best}"]`).getByRole("button", { name: "Bring back" }).click();
    await expect(page.getByRole("status")).toContainText("Keyword brought back.");
    await listHolds(page, /^Main/, [seed, best]);
    expect(source.calls).toHaveLength(calls);

    // A study is its owner's only.
    const stranger = await (await browser.newContext()).newPage();
    await registerWithEmail(stranger, uniqueEmail("stranger"));
    expect((await stranger.goto(studyUrl))?.status()).toBe(404);

    // The list sets the studies side by side.
    const row = page.locator(`[data-study="${name}"]`);
    await page.goto("/research");
    await expect(row.locator("[data-study-main]")).toHaveText("2", { timeout: 15_000 });
    await expect(row).toHaveAttribute("data-study-verdict", "no_go");
    await expect(row.locator("[data-study-long-tail]")).toHaveText("0");
    await expect(row.locator("[data-study-volume]")).toHaveText("15000");
    await expect(row.locator("[data-study-break-even]")).toHaveText("2.52");
    await expect(row.locator("[data-study-needed]")).toHaveText("194.67");
  } finally {
    await source.stop();
  }
});

/// Waits on the study's page until it lists `count` sites found in the first
/// results: they come from the read model, a moment behind the searches.
async function sitesListed(page: Page, count: number) {
  await expect(page.locator("[data-site]")).toHaveCount(count, { timeout: 20_000 });
}

/// Sends the keyword of a row of the tree's page where `to` says: one of
/// its buttons, or a parent category of its « Under… » menu. The page
/// shows what came of it without loading again.
async function move(page: Page, row: string, to: string, said: string) {
  const form = page.locator(row).locator("[data-place]");
  if (to.startsWith("Under ")) {
    await form.getByRole("button", { name: /^Under…/ }).click();
    await form.getByRole("button", { name: to, exact: true }).click();
  } else {
    await form.getByRole("button", { name: new RegExp(`^${to}`) }).click();
  }
  await expect(page.getByRole("status")).toContainText(said);
  await expect(page.locator("[data-picker][aria-busy]")).toHaveCount(0);
}

/// Shows one of the two lists of the tree's page, by its tab.
async function showList(page: Page, list: "to_choose" | "chosen" | "refused") {
  const name = { to_choose: /^To choose/, chosen: /^Chosen/, refused: /^Refused/ }[list];
  await page.locator("#kept").getByRole("link", { name }).click();
  await expect(page.locator("#kept")).toHaveAttribute("data-picker-list", list);
}

test("the kept keywords of a study become a category tree", async ({ page, browser }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `gants moto ${tag}`;
  const cheap = `${seed} pas cher`;
  const best = `meilleur ${seed}`;
  const named = (keyword: string) => keyword.charAt(0).toUpperCase() + keyword.slice(1);
  try {
    await registerWithEmail(page, uniqueEmail("planter"));
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(`Biker gloves ${Date.now()}`);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const studyUrl = page.url().split("?")[0];
    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await keywordsListed(page, 5);
    await listHolds(page, /^Too difficult/, [seed]);
    await page.locator(`[data-keyword="${seed}"]`).getByRole("button", { name: "Bring back" }).click();
    await listHolds(page, /^Main/, [seed, cheap, best]);
    const calls = source.calls.length;

    // The tree starts empty, from the three keywords the study keeps.
    await expect(page.locator("[data-study-categories]")).toHaveAttribute("data-study-categories", "0");
    await page.locator("[data-study-tree]").click();
    const treeUrl = page.url().split("?")[0];
    expect(treeUrl).toBe(`${studyUrl}/tree`);
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "empty");
    await expect(page.locator("[data-kept]")).toHaveCount(3);
    await expect(page.locator("[data-chosen]")).toHaveCount(0);
    await expect(page.locator("[data-tree-unpriced]")).toBeVisible();

    // A parent, a child of it, and one parked for later: nothing is chosen
    // until then, each leaves the list as it is, and the page never loads
    // again.
    await page.evaluate(() => ((window as any).stayed = true));
    await move(page, `[data-kept="${seed}"]`, "Parent", "Placed in the tree.");
    await expect(page.locator("[data-kept]")).toHaveCount(2);
    await expect(page.locator(`[data-kept="${cheap}"]`)).toHaveAttribute("data-stands", "main");
    await move(page, `[data-kept="${cheap}"]`, `Under ${named(seed)}`, "Placed in the tree.");
    await move(page, `[data-kept="${best}"]`, "Park", "Parked for later.");
    await expect(page.locator("[data-kept]")).toHaveCount(0);
    await expect(page.locator("#kept")).toContainText("Every keyword the study keeps is chosen or refused.");
    await expect(page.locator("[data-category]")).toHaveCount(2);
    const parent = page.locator(`[data-category="${seed}"]`);
    const child = page.locator(`[data-category="${cheap}"]`);
    await expect(parent).toHaveAttribute("data-category-level", "parent");
    await expect(parent.locator("[data-category-name]")).toHaveText(named(seed));
    await expect(parent).toHaveAttribute("data-category-slug", `gants-moto-${tag}`);
    await expect(parent.locator("[data-volume]")).toHaveText("12100");
    await expect(parent.locator("[data-cpc]")).toHaveText("$0.42");
    await expect(child).toHaveAttribute("data-category-level", "child");
    await expect(child).toHaveAttribute("data-category-slug", `gants-moto-${tag}-pas-cher`);
    // The chosen ones have a list of their own, shown without a load too.
    await showList(page, "chosen");
    await expect(page.locator("[data-chosen]")).toHaveCount(3);
    await expect(page.locator("[data-kept]")).toHaveCount(0);
    await expect(page.locator(`[data-chosen="${seed}"]`)).toHaveAttribute("data-stands", "parent");
    await expect(page.locator(`[data-chosen="${cheap}"]`)).toHaveAttribute("data-stands", "child");
    await expect(page.locator(`[data-chosen="${best}"]`)).toHaveAttribute("data-stands", "parked");
    expect(await page.evaluate(() => (window as any).stayed)).toBe(true);
    expect(page.url()).toBe(`${treeUrl}?list=chosen#kept`);
    // A parent stays where it is while it has a child.
    await expect(parent.locator("[data-place]")).toHaveCount(0);
    await expect(parent).toContainText("Move its children first");

    // The niche is named by the words of its seeds until its owner says:
    // a name without one of them is held back.
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "ready");
    await expect(page.locator("[data-niche-words]")).toHaveAttribute("data-niche-words", "seeds");
    await expect(page.getByLabel("The niche's own words")).toHaveValue(`gants\nmoto\n${tag}`);
    await page.getByLabel("The niche's own words").fill("casque");
    await page.getByRole("button", { name: "Save the words" }).click();
    await expect(page.getByRole("status")).toContainText("Saved: the names are checked again.");
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "held_back");
    await expect(page.locator("[data-tree-held-back]")).toHaveAttribute("data-tree-held-back", "2");
    await expect(child.locator('[data-category-problem="no_niche_word"]')).toBeVisible();
    await page.getByLabel("The niche's own words").fill("Motos");
    await page.getByRole("button", { name: "Save the words" }).click();
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "ready");
    await expect(page.locator("[data-niche-words]")).toHaveAttribute("data-niche-words", "said");

    // Once the sale is said, a category whose clicks cost too much against
    // its price is kept out of ads; a price of its own changes that.
    await expect(parent.locator("[data-category-ads]")).toHaveAttribute("data-category-ads", "");
    await page.goto(studyUrl);
    await expect(page.locator("[data-study-categories]")).toHaveAttribute("data-study-categories", "2");
    await page.getByLabel("Average price, VAT included").fill("60");
    await page.getByLabel("Supplier's cost").fill("15");
    await page.getByLabel("Sending a parcel").fill("4");
    await page.getByLabel("At the border").fill("5");
    await page.getByLabel("VAT in the price, in %").fill("20");
    await page.getByLabel("Fixed costs, for each sale").fill("1");
    await page.getByLabel("Payment fee, in % of the price").fill("1.5");
    await page.getByLabel("Payment fee, for each payment").fill("0.25");
    await page.getByRole("button", { name: "Save and score again" }).click();
    await expect(page.locator('[data-sale-line="needed"]')).toContainText("194.67");
    await page.goto(treeUrl);
    await expect(parent.locator("[data-ratio]")).toHaveText("142.85");
    await expect(parent.locator("[data-category-ads]")).toHaveAttribute("data-category-ads", "keep_out");
    await expect(child.locator("[data-ratio]")).toHaveText("193.54");
    await expect(child.locator("[data-category-ads]")).toHaveAttribute("data-category-ads", "keep_out");
    await page.getByLabel(`Average price of ${named(cheap)}, in EUR`).fill("70");
    await child.getByRole("button", { name: /^Save/ }).click();
    await expect(page.getByRole("status")).toContainText("Price saved.");
    await expect(child.locator("[data-category-price]")).toContainText("70.00");
    await expect(child.locator("[data-ratio]")).toHaveText("225.80");
    await expect(child.locator("[data-category-ads]")).toHaveAttribute("data-category-ads", "ads");

    // A parked keyword comes into the tree; a child goes out of it.
    await showList(page, "chosen");
    await move(page, `[data-chosen="${best}"]`, "Parent", "Placed in the tree.");
    await expect(page.locator('[data-category-level="parent"]')).toHaveCount(2);
    await expect(page.locator(`[data-chosen="${best}"]`)).toHaveAttribute("data-stands", "parent");
    await move(page, `[data-category="${cheap}"]`, "Take out", "Taken out.");
    await expect(page.locator("[data-category]")).toHaveCount(2);
    await expect(page.locator("[data-chosen]")).toHaveCount(2);
    await showList(page, "to_choose");
    await expect(page.locator("[data-kept]")).toHaveCount(1);
    await expect(page.locator(`[data-kept="${cheap}"]`)).toBeVisible();

    // A refused keyword leaves what is left to choose for a list of its
    // own, and comes back from it; the score keeps it all the same.
    await move(page, `[data-kept="${cheap}"]`, "Refuse", "Refused.");
    await expect(page.locator("[data-kept]")).toHaveCount(0);
    await expect(page.locator("#kept")).toContainText("Every keyword the study keeps is chosen or refused.");
    await showList(page, "refused");
    await expect(page.locator("[data-refused]")).toHaveCount(1);
    await expect(page.locator(`[data-refused="${cheap}"]`)).toHaveAttribute("data-stands", "refused");
    await page.reload();
    await expect(page.locator(`[data-refused="${cheap}"]`)).toBeVisible();
    await move(page, `[data-refused="${cheap}"]`, "Bring back", "Brought back.");
    await expect(page.locator("[data-refused]")).toHaveCount(0);
    await showList(page, "to_choose");
    await expect(page.locator(`[data-kept="${cheap}"]`)).toBeVisible();

    // A keyword the study stops keeping is held back where it stands.
    await page.goto(studyUrl);
    await listHolds(page, /^Main/, [seed, cheap, best]);
    await page.locator(`[data-keyword="${best}"]`).getByRole("button", { name: "Drop" }).click();
    await expect(page.getByRole("status")).toContainText("Keyword dropped.");
    // The tree's own part of the page is the picker's: it is as the page
    // loaded.
    await expect(async () => {
      await page.goto(treeUrl);
      await expect(page.locator(`[data-category="${best}"] [data-category-problem="not_kept"]`)).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "held_back");
    await expect(page.locator("[data-kept]")).toHaveCount(1);
    await showList(page, "chosen");
    await expect(page.locator(`[data-chosen="${best}"] [data-chosen-not-kept]`)).toBeVisible();

    // Nothing was fetched for any of it, and the tree is its owner's only.
    expect(source.calls).toHaveLength(calls);
    const stranger = await (await browser.newContext()).newPage();
    await registerWithEmail(stranger, uniqueEmail("stranger"));
    expect((await stranger.goto(treeUrl))?.status()).toBe(404);
  } finally {
    await source.stop();
  }
});

/// Starts a study from one seed, fetches it and brings its own keyword
/// back, so it keeps three: the seed, its cheap one and its best one.
async function studyOfThree(page: Page, seed: string) {
  await page.goto("/research/new");
  await page.getByLabel("Name").fill(`Study ${seed}`);
  await page.getByLabel("Seed keywords, one a line").fill(seed);
  await page.getByRole("button", { name: "Start the study" }).click();
  await expect(page.getByRole("status")).toContainText("Study started.");
  const studyUrl = page.url().split("?")[0];
  await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
  await seedStands(page, seed, "fetched");
  await keywordsListed(page, 5);
  await listHolds(page, /^Too difficult/, [seed]);
  await page.locator(`[data-keyword="${seed}"]`).getByRole("button", { name: "Bring back" }).click();
  await listHolds(page, /^Main/, [seed, `${seed} pas cher`, `meilleur ${seed}`]);
  return studyUrl;
}

/// Opens the tree's page and waits until what it created in a shop stands at
/// `state`: the categories are created off the page.
async function creationStands(page: Page, treeUrl: string, state: string) {
  await page.goto(treeUrl);
  await expect(page.locator("[data-create]")).toHaveAttribute("data-create", state, { timeout: 30_000 });
}

test("a study's tree is created as draft categories in a shop", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `gants moto ${tag}`;
  const cheap = `${seed} pas cher`;
  const best = `meilleur ${seed}`;
  const slugOf = (keyword: string) => keyword.replace(/ /g, "-");
  const named = (keyword: string) => keyword.charAt(0).toUpperCase() + keyword.slice(1);
  try {
    await registerWithEmail(page, uniqueEmail("founder"));
    const studyUrl = await studyOfThree(page, seed);
    const treeUrl = `${studyUrl}/tree`;

    // The sale said, the seed's clicks cost too much against its price;
    // its child is given a price of its own that pays for them.
    await page.goto(studyUrl);
    await page.getByLabel("Average price, VAT included").fill("60");
    await page.getByLabel("Supplier's cost").fill("15");
    await page.getByLabel("Sending a parcel").fill("4");
    await page.getByLabel("At the border").fill("5");
    await page.getByLabel("VAT in the price, in %").fill("20");
    await page.getByLabel("Fixed costs, for each sale").fill("1");
    await page.getByLabel("Payment fee, in % of the price").fill("1.5");
    await page.getByLabel("Payment fee, for each payment").fill("0.25");
    await page.getByRole("button", { name: "Save and score again" }).click();
    await expect(page.getByRole("status")).toContainText("Saved: the study is scored again.");
    await page.goto(treeUrl);
    await move(page, `[data-kept="${seed}"]`, "Parent", "Placed in the tree.");
    await move(page, `[data-kept="${cheap}"]`, `Under ${named(seed)}`, "Placed in the tree.");
    await page.getByLabel(`Average price of ${named(cheap)}, in EUR`).fill("70");
    await page.locator(`[data-category="${cheap}"]`).getByRole("button", { name: /^Save/ }).click();
    await expect(page.getByRole("status")).toContainText("Price saved.");

    // A name held back holds everything back.
    await page.getByLabel("The niche's own words").fill("casque");
    await page.getByRole("button", { name: "Save the words" }).click();
    await expect(page.locator("[data-create-held-back]")).toBeVisible();
    await expect(page.locator("[data-create-new]")).toHaveCount(0);
    await page.getByLabel("The niche's own words").fill("moto");
    await page.getByRole("button", { name: "Save the words" }).click();
    await expect(page.locator("[data-tree]")).toHaveAttribute("data-tree", "ready");

    // One action: the shop, then its categories, as drafts.
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create", "none");
    const shop = `Biker gloves ${tag}`;
    await page.getByLabel("Create a shop from this study").fill(shop);
    await page.getByRole("button", { name: "Create the shop and its categories" }).click();
    await expect(page.getByRole("status")).toContainText("The categories are being created as drafts.");
    await creationStands(page, treeUrl, "done");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create-created", "2");
    await expect(page.locator(`[data-created="${slugOf(seed)}"]`)).toBeVisible();
    const shopSlug = await page.locator("[data-create-shop]").getAttribute("data-create-shop");
    expect(shopSlug).toBe(`biker-gloves-${tag}`);

    // The shop is the user's, and holds the tree: nothing published, the
    // parent kept out of ads, its child under it.
    await page.goto(`/t/${shopSlug}/categories`);
    await expect(page.locator("[data-category]")).toHaveCount(2, { timeout: 15_000 });
    const parent = page.locator(`[data-category="${slugOf(seed)}"]`);
    const child = page.locator(`[data-category="${slugOf(cheap)}"]`);
    await expect(parent).toHaveAttribute("data-category-depth", "0");
    await expect(parent.locator("[data-category-draft]")).toBeVisible();
    await expect(parent.locator("[data-category-out-of-ads]")).toBeVisible();
    await expect(child).toHaveAttribute("data-category-depth", "1");
    await expect(child.locator("[data-category-draft]")).toBeVisible();
    await expect(child.locator("[data-category-out-of-ads]")).toHaveCount(0);
    await page.goto(treeUrl);
    await page.locator(`[data-created="${slugOf(cheap)}"]`).getByRole("link").click();
    await expect(page.getByRole("heading", { level: 1 })).toContainText(named(cheap));
    await expect(page.locator("[data-category-published]")).toHaveAttribute("data-category-published", "no");
    await expect(page.getByLabel("Search engines' title")).toHaveValue(named(cheap));

    // A keyword placed later is left to create, in the study's shop only.
    await page.goto(treeUrl);
    await move(page, `[data-kept="${best}"]`, "Parent", "Placed in the tree.");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create", "partial");
    await expect(page.locator(`[data-left="${slugOf(best)}"]`)).toHaveAttribute("data-left-state", "ready");
    await expect(page.locator("[data-create-new]")).toHaveCount(0);
    await page.getByRole("button", { name: `Create 1 draft category in ${shop}` }).click();
    await creationStands(page, treeUrl, "done");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create-created", "3");

  } finally {
    await source.stop();
  }
});

test("a tree is created in a shop of its owner, where a taken address is said first", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const slugOf = (keyword: string) => keyword.replace(/ /g, "-");
  const named = (keyword: string) => keyword.charAt(0).toUpperCase() + keyword.slice(1);
  try {
    await registerWithEmail(page, uniqueEmail("merchant"));
    // In a shop that exists, an address already taken is said before
    // anything is created, and holds back what is under it.
    const other = `casque moto ${tag}`;
    const otherTreeUrl = `${await studyOfThree(page, other)}/tree`;
    const { name: handMade, slug: handMadeSlug } = uniqueTenant("Hand Made");
    await createTenant(page, handMade);
    await page.goto(`/t/${handMadeSlug}/categories`);
    await page.getByLabel("Name").fill(named(other));
    await page.getByRole("button", { name: "Create category" }).click();
    await expect(page.getByRole("status")).toContainText("Category created.");
    const takenUrl = page.url().split("?")[0];
    await page.goto(otherTreeUrl);
    await move(page, `[data-kept="${other}"]`, "Parent", "Placed in the tree.");
    await move(page, `[data-kept="${other} pas cher"]`, `Under ${named(other)}`, "Placed in the tree.");
    await move(page, `[data-kept="meilleur ${other}"]`, "Parent", "Placed in the tree.");
    // The shops offered come from a read model, which trails the shop's
    // creation: the page is read again until it lists the shop (#776).
    await page.goto(otherTreeUrl);
    await expect(page.getByLabel("Create in a shop").getByRole("option", { name: handMade })).toBeAttached({ timeout: 15_000 });
    await page.getByLabel("Create in a shop").selectOption({ label: handMade });
    await page.getByRole("button", { name: "See what would be created" }).click();
    await expect(page).toHaveURL(new RegExp(`shop=${handMadeSlug}`));
    await expect(page.locator(`[data-left="${slugOf(other)}"]`)).toHaveAttribute("data-left-state", "taken");
    await expect(page.locator(`[data-left="${slugOf(other)}-pas-cher"]`)).toHaveAttribute("data-left-state", "under_taken");
    await expect(page.locator(`[data-left="meilleur-${slugOf(other)}"]`)).toHaveAttribute("data-left-state", "ready");
    await page.getByRole("button", { name: `Create 1 draft category in ${handMade}` }).click();
    await creationStands(page, otherTreeUrl, "partial");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create-created", "1");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create-left", "2");
    await expect(page.locator("[data-create-shop]")).toHaveAttribute("data-create-shop", handMadeSlug);

    // The address freed in the shop, what is left is created.
    await page.goto(takenUrl);
    await page.getByRole("button", { name: "Archive" }).click();
    await expect(page.getByRole("status")).toContainText("Category archived.");
    await page.goto(otherTreeUrl);
    await expect(page.locator(`[data-left="${slugOf(other)}"]`)).toHaveAttribute("data-left-state", "ready", { timeout: 15_000 });
    await page.getByRole("button", { name: `Create 2 draft categories in ${handMade}` }).click();
    await creationStands(page, otherTreeUrl, "done");
    await expect(page.locator("[data-create]")).toHaveAttribute("data-create-created", "3");
  } finally {
    await source.stop();
  }
});

test("the first results say whether a specialist holds the niche", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `litière ${tag}`;
  const cheap = `${seed} pas cher`;
  const best = `meilleur ${seed}`;
  const start = async (name: string, seed: string) => {
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(name);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await keywordsListed(page, 5);
  };
  try {
    await registerWithEmail(page, uniqueEmail("rival"));
    await start(`Litters ${Date.now()}`, seed);

    // Nothing is searched until asked for, and the cost is said before.
    const competition = page.locator("#competition");
    await testStands(page, "main_keywords", "failed");
    await expect(competition).toHaveAttribute("data-competition", "not_checked");
    await expect(competition.locator("[data-site]")).toHaveCount(0);
    await expect(competition.locator("[data-search-cost]")).toContainText("One paid search each: $0.0080 at the most.");
    expect(source.searches).toHaveLength(0);
    await competition.getByRole("button", { name: "Search the first results of 2 main keywords" }).click();
    await expect(page.getByRole("status")).toContainText("The first results are being searched.");

    // The two every search finds, and one of each keyword's own; the ad is
    // not a result.
    await sitesListed(page, 4);
    expect(source.searches).toHaveLength(2);
    expect(source.searches).toContainEqual({ keyword: cheap, locationCode: 2250, languageCode: "fr" });
    const amazon = page.locator('[data-site="amazon.fr"]');
    const zooplus = page.locator('[data-site="zooplus.fr"]');
    await expect(page.locator("[data-site]").first()).toHaveAttribute("data-site", "amazon.fr");
    await expect(amazon.locator("[data-site-keywords]")).toHaveText("2 of 2");
    await expect(amazon.locator("[data-site-places]")).toHaveText("1, 1");
    await expect(zooplus.locator("[data-site-places]")).toHaveText("2, 2");
    await expect(amazon).toHaveAttribute("data-site-decides", "yes");
    const own = page.locator(`[data-site="${sitesFor(best)[2]}"]`);
    await expect(own).toHaveAttribute("data-site-decides", "no");
    await expect(own.locator("[data-site-places]")).toHaveText("3");
    await expect(page.locator('[data-site="ads.example"]')).toHaveCount(0);
    // Which keywords a site holds, and at what place; and the other way
    // round, the sites of each keyword in order (#872).
    await expect(amazon.locator("[data-site-keyword]")).toHaveCount(2);
    await expect(amazon.locator(`[data-site-keyword="${best}"]`)).toHaveAttribute("data-site-place", "1");
    await expect(own.locator("[data-site-keyword]")).toHaveCount(1);
    const ofBest = page.locator(`[data-keyword-results="${best}"]`);
    const ofCheap = page.locator(`[data-keyword-results="${cheap}"]`);
    await expect(ofBest.locator("[data-keyword-site]")).toHaveCount(3);
    await expect(ofBest.locator("[data-keyword-site]").first()).toHaveAttribute("data-keyword-site", "amazon.fr");
    await expect(ofBest.locator("[data-keyword-site]").nth(2)).toHaveAttribute("data-keyword-site", sitesFor(best)[2]);
    await expect(ofBest).toHaveAttribute("data-keyword-holder", "to_mark");
    await expect(ofBest).toContainText("3 sites to mark");
    await expect(page.locator("[data-keywords-free]")).toHaveCount(0);
    // Both searches were paid, beside the fetch.
    await spentToday(page, 12480 + 8000);

    // Until the sites found for both keywords are marked, nothing is said.
    const test = page.locator('[data-test="no_specialist"]');
    await expect(test).toHaveAttribute("data-test-state", "not_checked");
    await expect(test.locator("[data-test-numbers]")).toContainText("2 sites found for 2 main keywords or more to mark");
    await amazon.getByRole("button", { name: "Generalist" }).click();
    await expect(page).toHaveURL(/#competition$/);
    await expect(amazon).toHaveAttribute("data-site-mark", "generalist");
    await expect(amazon.getByRole("button", { name: "Generalist" })).toHaveCount(0);
    await expect(test).toHaveAttribute("data-test-state", "not_checked");

    // A specialist for both keywords holds the niche; a generalist does not.
    await zooplus.getByRole("button", { name: "Specialist" }).click();
    await expect(test).toHaveAttribute("data-test-state", "failed");
    await expect(test.locator("[data-test-numbers]")).toContainText("1 specialist shop found");
    await expect(competition).toHaveAttribute("data-competition", "failed");
    await expect(ofBest).toHaveAttribute("data-keyword-holder", "specialist");
    await expect(ofBest.locator('[data-keyword-site="zooplus.fr"]')).toHaveAttribute("data-keyword-site-mark", "specialist");
    await zooplus.getByRole("button", { name: "Generalist" }).click();
    await expect(test).toHaveAttribute("data-test-state", "passed");
    // A keyword is free of a specialist once every site of its results is
    // a generalist, its own site too: the other keyword's is not marked.
    await expect(ofBest).toHaveAttribute("data-keyword-holder", "to_mark");
    await own.getByRole("button", { name: "Generalist" }).click();
    await expect(ofBest).toHaveAttribute("data-keyword-holder", "no_specialist");
    await expect(ofCheap).toHaveAttribute("data-keyword-holder", "to_mark");
    await expect(page.locator("[data-keywords-free]")).toContainText(`No specialist holds: ${best}.`);
    await expect(test).toHaveAttribute("data-test-state", "passed");
    await zooplus.getByRole("button", { name: "Specialist" }).click();
    await expect(test).toHaveAttribute("data-test-state", "failed");

    // Every keyword searched: asking again is offered, with its cost.
    await expect(competition.getByRole("button", { name: "Search them all again" })).toBeVisible();
    await expect(competition.locator("[data-search-cost]")).toContainText("costs $0.0080 at the most");

    // The marks are the user's: the next study knows both sites.
    const other = `gamelle ${tag}`;
    await start(`Bowls ${Date.now()}`, other);
    await testStands(page, "main_keywords", "failed");
    await page.locator("#competition").getByRole("button", { name: "Search the first results of 2 main keywords" }).click();
    await sitesListed(page, 4);
    await expect(page.locator('[data-site="amazon.fr"]')).toHaveAttribute("data-site-mark", "generalist");
    await expect(page.locator('[data-site="zooplus.fr"]')).toHaveAttribute("data-site-mark", "specialist");
    await expect(page.locator('[data-test="no_specialist"]')).toHaveAttribute("data-test-state", "failed");
    expect(source.searches).toHaveLength(4);
  } finally {
    await source.stop();
  }
});

// A main keyword no specialist holds starts a narrower study (#881): in the
// parent's country and language, from what was said of its sale, its
// keywords fetched at once as the form says before it is pressed. The two
// studies name each other, and each keeps its own verdict in the list.
test("a keyword no specialist holds starts a narrower study", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `fontaine ${tag}`;
  const best = `meilleur ${seed}`;
  const broad = `Fountains ${Date.now()}`;
  try {
    await registerWithEmail(page, uniqueEmail("narrower"));
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(broad);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const broadUrl = page.url().split("?")[0];
    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await keywordsListed(page, 5);
    await page.getByLabel("Average price, VAT included").fill("60");
    await page.getByLabel("Supplier's cost").fill("15");
    await page.getByRole("button", { name: "Save and score again" }).click();
    await expect(page.getByLabel("Average price, VAT included")).toHaveValue(/^60/);

    // Nothing to narrow from until a keyword's every site is a generalist.
    const competition = page.locator("#competition");
    await competition.getByRole("button", { name: "Search the first results of 2 main keywords" }).click();
    await sitesListed(page, 4);
    await expect(page.locator("[data-narrow]")).toHaveCount(0);
    for (const site of ["amazon.fr", "zooplus.fr", sitesFor(best)[2]]) {
      const row = page.locator(`[data-site="${site}"]`);
      await row.getByRole("button", { name: "Generalist" }).click();
      await expect(row).toHaveAttribute("data-site-mark", "generalist");
    }
    await expect(page.locator("[data-keywords-free]")).toContainText(`No specialist holds: ${best}.`);

    // The form offers that keyword, ticked, and says what pressing costs.
    const narrow = page.locator("[data-narrow]");
    const choice = narrow.locator(`[data-narrow-keyword="${best}"]`);
    await expect(narrow.locator("[data-narrow-keyword]")).toHaveCount(1);
    await expect(choice).toBeChecked();
    await expect(narrow.locator("[data-narrow-fetched]")).toHaveCount(0);
    const cost = narrow.locator("[data-narrow-cost]");
    await expect(cost).toContainText("one paid call to the keyword source each");
    await expect(cost).toContainText("answered from that fetch at no cost");
    await expect(cost).toContainText("$0.0040 a keyword at the most");

    // A study starts from one keyword at least.
    await choice.uncheck();
    await narrow.getByRole("button", { name: "Start a study from these keywords" }).click();
    await expect(page.getByText("Tick one keyword at least for the new study to start from.")).toBeVisible();
    expect(page.url().split("?")[0]).toBe(broadUrl);

    // Left unnamed, the new study goes by its keyword; it is fetched at
    // once, and holds the parent's sale.
    await expect(choice).toBeChecked();
    await narrow.getByRole("button", { name: "Start a study from these keywords" }).click();
    await expect(page.getByRole("status")).toContainText("Study started. Its keywords are being fetched.");
    const narrowUrl = page.url().split("?")[0];
    expect(narrowUrl).not.toBe(broadUrl);
    await expect(page.locator("[data-study-name]")).toHaveAttribute("data-study-name", best);
    await seedStands(page, best, "fetched");
    await keywordsListed(page, 5);
    await expect(page.getByLabel("Average price, VAT included")).toHaveValue(/^60/);
    await expect(page.getByLabel("Supplier's cost")).toHaveValue(/^15/);
    // Its seed's fetch was paid, beside the parent's fetch and searches.
    await spentToday(page, 12480 + 8000 + 12480);
    expect(source.searches).toHaveLength(2);

    // Each names the other.
    const from = page.locator("[data-narrowed-from]");
    await expect(from).toContainText(`Narrowed from ${broad}`);
    await from.getByRole("link", { name: broad }).click();
    await expect(page.locator("[data-study-name]")).toHaveAttribute("data-study-name", broad);
    await expect(page.locator("[data-narrowed]")).toHaveAttribute("data-narrowed", "1");
    await expect(page.locator(`[data-narrowed-study="${best}"]`)).toHaveAttribute("href", new URL(narrowUrl).pathname);
    // Fetched for the narrower study, the keyword would now cost nothing.
    await expect(page.locator("[data-narrow] [data-narrow-fetched]")).toHaveCount(1);

    // Side by side in the list, the narrow one under its parent's name.
    await page.goto("/research");
    await expect(page.locator(`[data-study="${best}"] [data-study-narrowed-from]`)).toHaveText(`narrowed from ${broad}`);
    await expect(page.locator(`[data-study="${broad}"] [data-study-narrowed-from]`)).toHaveCount(0);
  } finally {
    await source.stop();
  }
});

// A study is made again for another country (#961): its owner picks where,
// then says what that country searches for each seed, and nothing is paid
// before the form is sent. The new study is searched there, starts from the
// source's sale, and the two name each other.
test("a study is made again for another country", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const writer = new FakeWriter();
  await writer.start();
  const tag = Date.now().toString(36);
  const seed = `fontaine a chat ${tag}`;
  const there = `cat fountain ${tag}`;
  const french = `Fontaines ${Date.now()}`;
  try {
    await registerWithEmail(page, uniqueEmail("abroad"));
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(french);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const frenchUrl = page.url().split("?")[0];
    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await page.getByLabel("Average price, VAT included").fill("60");
    await page.getByLabel("Supplier's cost").fill("15");
    await page.getByRole("button", { name: "Save and score again" }).click();
    await expect(page.getByLabel("Average price, VAT included")).toHaveValue(/^60/);
    await expect(page.locator("[data-study-countries]")).toHaveAttribute("data-study-countries", "0");

    // Where: every place the source covers but the study's own.
    await page.locator("[data-study-country]").click();
    const place = page.locator("[data-country-place]");
    await expect(place.getByLabel("Searched in").locator("option")).toHaveText(["United States · English"]);
    await place.getByRole("button", { name: "Continue" }).click();

    // What that country searches, seed by seed: nothing is typed for the
    // owner in another language, and nothing was paid so far.
    const form = page.locator("[data-country-seeds]");
    await expect(form).toHaveAttribute("data-country-seeds", "US · en");
    await expect(form.getByLabel("Name of the new study")).toHaveValue(`${french} · US`);
    await expect(form.getByLabel(seed, { exact: true })).toHaveValue("");
    await expect(form.locator("[data-country-cost]")).toContainText("Nothing is paid until you start the study.");
    await expect(form.locator("[data-country-taken-over]")).toContainText("starts from what you said of this one");
    expect(source.calls).toHaveLength(1);

    // The writer drafts them when asked (#1208): one paid call for the
    // whole list, said before it is made, whose answer fills the inputs
    // as a machine's draft. Nothing is fetched on it, and no study starts.
    const draft = page.locator("[data-country-draft]");
    await expect(draft).toContainText("One paid call to the writer for the whole list");
    await expect(draft).toContainText("Nothing is fetched from the keyword source here.");
    expect(writer.calls).toHaveLength(0);
    await draft.getByRole("button", { name: "Draft the seeds in English" }).click();
    const drafted = page.locator("[data-country-drafted]");
    await expect(drafted).toHaveAttribute("data-country-drafted", "yes");
    await expect(drafted).toContainText("The writer drafted 1 of 1 seeds for English (0.02 USD).");
    await expect(drafted).toContainText("These are a machine's drafts: check each");
    await expect(form).toHaveAttribute("data-country-seeds", "US · en");
    await expect(form.getByLabel(seed, { exact: true })).toHaveValue(seedThere(seed, "en"));
    await expect(form.getByLabel("Name of the new study")).toHaveValue(`${french} · US`);
    expect(writer.calls).toHaveLength(1);
    expect(writer.calls[0].said).toContain(`Searched now in: FR (language: fr)\nTo be searched in: US (language: en)`);
    expect(writer.calls[0].said).toContain(`- ${seed}`);
    expect(source.calls).toHaveLength(1);
    await expect(page.locator("[data-study-countries]")).toHaveCount(0);
    // The owner would not search it: emptied, it is passed over.
    await form.getByLabel(seed, { exact: true }).fill("");

    // A study starts from one seed at least.
    await form.getByRole("button", { name: "Start the study and fetch its keywords" }).click();
    await expect(page.getByRole("alert").first()).toContainText("one seed keyword at least");
    expect(source.calls).toHaveLength(1);

    // One seed too many: the form comes back with everything typed in it.
    const more = form.getByLabel("Seeds that country has of its own, one a line");
    const many = Array.from({ length: 20 }, (_, n) => `seed ${tag} ${n}`).join("\n");
    await form.getByLabel(seed, { exact: true }).fill(there);
    await form.getByLabel("Name of the new study").fill(`${french} · USA`);
    await more.fill(many);
    await form.getByRole("button", { name: "Start the study and fetch its keywords" }).click();
    await expect(page.getByRole("alert").first()).toContainText("A study holds at most 20 seed keywords.");
    await expect(form).toHaveAttribute("data-country-seeds", "US · en");
    await expect(form.getByLabel(seed, { exact: true })).toHaveValue(there);
    await expect(form.getByLabel("Name of the new study")).toHaveValue(`${french} · USA`);
    await expect(more).toHaveValue(many);
    expect(source.calls).toHaveLength(1);

    await more.fill("");
    await form.getByLabel("Name of the new study").fill(`${french} · US`);
    await form.getByRole("button", { name: "Start the study and fetch its keywords" }).click();
    await expect(page.getByRole("status")).toContainText("Study started. Its keywords are being fetched.");
    const thereUrl = page.url().split("?")[0];
    expect(thereUrl).not.toBe(frenchUrl);
    await expect(page.locator("[data-study-name]")).toHaveAttribute("data-study-name", `${french} · US`);
    await seedStands(page, there, "fetched");
    await keywordsListed(page, 5);
    // Searched there, and in that country's language.
    expect(source.calls).toHaveLength(2);
    expect(source.calls[1]).toMatchObject({ locationCode: 2840, languageCode: "en" });
    // It starts from the source's sale.
    await expect(page.getByLabel("Average price, VAT included")).toHaveValue(/^60/);
    await expect(page.getByLabel("Supplier's cost")).toHaveValue(/^15/);

    // Each names the other.
    const from = page.locator("[data-country-of]");
    await expect(from).toContainText(`The same niche as ${french} (FR · fr)`);
    await expect(page.locator('[data-country-study="FR:fr"]')).toHaveCount(1);
    await from.getByRole("link", { name: french, exact: true }).click();
    await expect(page.locator("[data-study-name]")).toHaveAttribute("data-study-name", french);
    await expect(page.locator("[data-study-countries]")).toHaveAttribute("data-study-countries", "1");
    await expect(page.locator('[data-country-study="US:en"] a')).toHaveAttribute("href", new URL(thereUrl).pathname);
    await expect(page.locator("[data-country-of]")).toHaveCount(0);

    // The two countries side by side: each as it was scored, with what a
    // sale leaves there, and the seed beside the one that stands for it.
    await page.locator("[data-study-side-by-side]").click();
    await expect(page.locator("[data-countries]")).toHaveAttribute("data-countries", "2");
    const rows = page.locator("[data-country]");
    await expect(rows.nth(0)).toHaveAttribute("data-country", "FR:fr");
    await expect(rows.nth(1)).toHaveAttribute("data-country", "US:en");
    await expect(rows.nth(0)).toContainText("this study");
    for (const row of [rows.nth(0), rows.nth(1)]) {
      await expect(row.locator("[data-country-main]")).toHaveText("2");
      await expect(row.locator("[data-country-leaves]")).toContainText("€");
      await expect(row.locator("[data-country-break-even]")).not.toHaveText("–");
      await expect(row.locator("[data-country-holders]")).toContainText("Not searched yet");
    }
    await expect(page.locator("[data-seed-lines]")).toHaveAttribute("data-seed-lines", "1");
    const line = page.locator(`[data-seed-line="${seed}"]`);
    await expect(line.locator("[data-seed-there]")).toHaveText([seed, there]);
    await page.getByRole("link", { name: `Back to ${french}`, exact: true }).click();
    await expect(page.locator("[data-study-name]")).toHaveAttribute("data-study-name", french);

    // A second study there is said, not refused.
    await page.locator("[data-study-country]").click();
    await page.locator("[data-country-place]").getByRole("button", { name: "Continue" }).click();
    await expect(page.locator("[data-country-already]")).toContainText(`${french} · US`);

    // In the list, the country's study under its source's name.
    await page.goto("/research");
    await expect(page.locator(`[data-study="${french} · US"] [data-study-country-of]`)).toHaveText(`the same niche as ${french}`);
    await expect(page.locator(`[data-study="${french}"] [data-study-country-of]`)).toHaveCount(0);
  } finally {
    await writer.stop();
    await source.stop();
  }
});

// A shop goes by one study a country (#961): its owner links a study to a
// shop of theirs, and the same study made for another country is linked
// beside it, not in its place.
test("a shop goes by one study a country", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `gamelle chat ${tag}`;
  const french = `Gamelles ${Date.now()}`;
  try {
    await registerWithEmail(page, uniqueEmail("countries"));
    const shop = uniqueTenant("Gamelles");
    await createTenant(page, shop.name);
    const slug = new URL(page.url()).pathname.split("/")[2];
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(french);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const frenchUrl = page.url().split("?")[0];

    // Linked by its owner to a shop whose catalog they manage.
    const card = page.locator("#shop");
    await expect(card).toHaveAttribute("data-study-shop", "");
    // The shops offered come from a read model, which trails the shop's
    // creation: the page is read again until it lists the shop.
    await expect(async () => {
      await page.reload();
      await expect(card.getByLabel("Shop").locator("option", { hasText: shop.name })).toHaveCount(1, { timeout: 500 });
    }).toPass();
    await card.getByLabel("Shop").selectOption({ label: shop.name });
    await card.getByRole("button", { name: "Link the study" }).click();
    await expect(page.getByRole("status")).toContainText(`${shop.name} goes by this study for FR · fr.`);
    await expect(card).toHaveAttribute("data-study-shop", slug);

    // The same study for another country is linked to the shop too,
    // unless its owner unticks it.
    await page.locator("[data-study-country]").click();
    await page.locator("[data-country-place]").getByRole("button", { name: "Continue" }).click();
    const form = page.locator("[data-country-seeds]");
    await expect(form.locator("[data-country-link]")).toBeChecked();
    await form.getByLabel(seed, { exact: true }).fill(`cat bowl ${tag}`);
    await form.getByRole("button", { name: "Start the study and fetch its keywords" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const thereUrl = page.url().split("?")[0];
    expect(thereUrl).not.toBe(frenchUrl);
    await expect(card).toHaveAttribute("data-study-shop", slug);
    await expect(card.locator("[data-shop-replaced]")).toHaveCount(0);

    // The first study is still the shop's, for its own country.
    await page.goto(frenchUrl);
    await expect(card).toHaveAttribute("data-study-shop", slug);
    await expect(card.locator("[data-shop-replaced]")).toHaveCount(0);

    // Taken off, the country's study is no shop's; the first one stays.
    await page.goto(thereUrl);
    await card.getByRole("button", { name: "Take it off this shop" }).click();
    await expect(page.getByRole("status")).toContainText("The study is linked to no shop.");
    await expect(card).toHaveAttribute("data-study-shop", "");
    await page.goto(frenchUrl);
    await expect(card).toHaveAttribute("data-study-shop", slug);
  } finally {
    await source.stop();
  }
});

test("a study needs a seed and a place the source covers", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  try {
    await registerWithEmail(page, uniqueEmail("researcher"));
    await page.goto("/research/new");
    await page.getByLabel("Name").fill("Nowhere");
    await page.getByLabel("Seed keywords, one a line").fill("   ");
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page).toHaveURL(/error=study_without_seed/);
    await expect(page.getByRole("alert").first()).toContainText("one seed keyword at least");

    // A place typed past the list is refused.
    await page.getByLabel("Name").fill("Nowhere");
    await page.getByLabel("Seed keywords, one a line").fill("griffoir");
    await page.getByLabel("Searched in").evaluate((select: HTMLSelectElement) => {
      select.options[0].value = "ZZ:zz";
      select.selectedIndex = 0;
    });
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page).toHaveURL(/error=invalid_study_place/);
  } finally {
    await source.stop();
  }
});

// An assistant with a key that may spend: it fetches a study's keywords for
// its user, within that user's cap, and what the call cost is on the key's
// log. What it suggests for the checks made by hand waits on the study's
// own page until its owner takes it.
test("an assistant fetches a study's keywords with a key that may spend, and suggests its hand checks", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `tapis de souris ${tag}`;
  try {
    await registerWithEmail(page, uniqueEmail("agent-research"));
    const shop = uniqueTenant("Agent Study");
    await createTenant(page, shop.name);

    // Two keys of one shop: one as keys are made, one ticked to spend.
    const makeKey = async (label: string, spends: boolean) => {
      await page.goto("/auth/agent-keys");
      const form = page.locator("[data-agent-key-form]");
      await expect(form).toBeVisible({ timeout: 15_000 });
      await form.getByLabel("Label").fill(label);
      const grants = form.locator("[data-agent-key-shop]").filter({ hasText: shop.name });
      await grants.getByRole("checkbox", { name: /^products:read/ }).check();
      if (spends) {
        await form.getByRole("checkbox", { name: /^This key may spend/ }).check();
      }
      await form.getByRole("button", { name: "Make the key" }).click();
      await expect(page.getByRole("status")).toContainText("Key made.");
      return (await page.locator("[data-agent-key-token]").textContent())?.trim() ?? "";
    };
    const call = async (token: string, name: string, args: unknown) => {
      const answer = await page.request.post("/mcp", {
        headers: { Authorization: `Bearer ${token}` },
        data: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } },
      });
      const result = (await answer.json()).result;
      return { refused: result.isError as boolean, text: result.content[0].text as string };
    };
    const study = { name: `Mouse mats ${tag}`, country: "FR", language: "fr", seeds: [seed] };

    const thrifty = await makeKey("Thrifty", false);
    const refused = await call(thrifty, "fetch_keywords", study);
    expect(refused.refused).toBe(true);
    expect(refused.text).toContain("This key may not spend.");
    expect(source.calls).toHaveLength(0);

    const spender = await makeKey("Spender", true);
    const spending = page.locator("[data-agent-key]").filter({ hasText: "Spender" });
    await expect(spending.locator("[data-agent-key-spends]")).toHaveAttribute("data-agent-key-spends", "yes");
    await expect(page.locator("[data-agent-key]").filter({ hasText: "Thrifty" }).locator("[data-agent-key-spends]")).toHaveAttribute(
      "data-agent-key-spends",
      "no",
    );

    // One paid call, made at once: the answer says what came and its cost.
    const fetched = await call(spender, "fetch_keywords", study);
    expect(fetched.refused).toBe(false);
    const said = JSON.parse(fetched.text);
    expect(said.seeds).toEqual([{ seed, status: "fetched", keywords: 5, error: null }]);
    expect(said.cost_usd).toBe(0.01248);
    expect(source.calls).toHaveLength(1);

    // The key's log says what the call cost.
    await page.goto("/auth/agent-keys");
    await expect(spending.locator("[data-agent-key-spent]")).toHaveText("$0.0125");
    await spending.getByText("Its last calls").click();
    await expect(spending.locator("[data-agent-key-log]")).toContainText("fetch_keywords");
    await expect(spending.locator("[data-agent-call-cost]").first()).toHaveText("$0.0125");

    // The study is the user's own, and counts to their day.
    await page.goto(`/research/${said.study_id}`);
    await expect(page.locator("[data-study-name]")).toHaveText(study.name);
    await expect(page.locator(`[data-seed="${seed}"]`)).toHaveAttribute("data-seed-status", "fetched");
    await spentToday(page, 12480);
    await keywordsListed(page, 5);
    const whole = JSON.parse((await call(spender, "get_study", { study_id: said.study_id })).text);
    expect(whole.keywords.scored).toBe(5);
    expect(whole.tests).toHaveLength(6);

    // What it suggests for the hand checks waits on the study's page.
    await expect(page.locator("[data-study-suggested]")).toHaveCount(0);
    const suggested = await call(spender, "propose_study_checks", {
      study_id: said.study_id,
      brands: ["Logitech", "razer"],
      products_at_the_supplier: 64,
      specialists: ["tapis-souris.example"],
      reason: "Two brands hold a third of the searches.",
    });
    expect(suggested.refused).toBe(false);
    expect(JSON.parse(suggested.text).waits_at).toBe(`/research/${said.study_id}`);
    await page.reload();
    const card = page.locator("[data-study-suggested]");
    await expect(card).toHaveAttribute("data-study-suggested", "agent Spender");
    await expect(card.locator("[data-suggested-reason]")).toHaveText("Two brands hold a third of the searches.");
    await expect(card.locator("[data-suggested-brands]")).toHaveText("Logitech, razer");
    await expect(card.locator("[data-suggested-site]")).toHaveAttribute("data-suggested-site", "tapis-souris.example");
    // Nothing of it counts yet.
    await expect(page.getByLabel("Brands to drop, one a line")).toHaveValue("");

    await card.getByRole("button", { name: "Take these" }).click();
    await expect(page.getByRole("status")).toContainText("Taken: the study is scored with it.");
    await expect(page.locator("[data-study-suggested]")).toHaveCount(0);
    await expect(page.getByLabel("Brands to drop, one a line")).toHaveValue("Logitech\nrazer");
    await expect(page.getByLabel("Good products found at the supplier")).toHaveValue("64");
  } finally {
    await source.stop();
  }
});

test("a keyword is looked around without a study of its own", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `transat ${tag}`;
  const baby = `${seed} pas cher`;
  const deeper = `meilleur ${baby}`;
  const lookStands = (status: string) =>
    expect(page.locator("h1[data-look]")).toHaveAttribute("data-look-status", status, { timeout: 20_000 });
  try {
    await registerWithEmail(page, uniqueEmail("looker"));
    await page.goto("/research/new");
    await page.getByLabel("Name").fill(`Transats ${tag}`);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const studyUrl = page.url().split("?")[0];
    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    await keywordsListed(page, 5);

    // The seed's own keyword opens nothing: its keywords are the study's.
    await expect(page.locator(`[data-look-ask="${seed}"]`)).toHaveCount(0);
    await expect(page.locator("#looks")).toHaveCount(0);

    // One click on a keyword fetches what is searched around it, on a page
    // of its own.
    await page.locator(`[data-look-ask="${baby}"]`).click();
    await expect(page).toHaveURL(/\/look\?keyword=/);
    await expect(page.locator("h1[data-look]")).toHaveText(baby);
    await lookStands("fetched");
    await keywordsListed(page, 5);
    const around = keywordsFor(baby);
    await expect(page.locator("[data-keyword]").first()).toHaveAttribute("data-keyword", around[0].keyword);
    await expect(page.locator(`[data-keyword="${around[1].keyword}"] [data-volume]`)).toHaveText("5400");
    expect(source.calls).toContainEqual({ keyword: baby, locationCode: 2250, languageCode: "fr" });
    expect(source.calls).toHaveLength(2);
    // Its own keyword opens nothing more.
    await expect(page.locator(`[data-look-ask="${baby}"]`)).toHaveCount(0);

    // A keyword of the look opens the next one.
    await page.locator(`[data-look-ask="${deeper}"]`).click();
    await expect(page.locator("h1[data-look]")).toHaveText(deeper);
    await lookStands("fetched");
    await keywordsListed(page, 5);
    expect(source.calls).toHaveLength(3);

    // The study still holds its seed's keywords only, and lists its looks.
    await page.getByRole("link", { name: /^Back to Transats/ }).click();
    await expect(page.locator("[data-study-keywords]")).toHaveAttribute("data-study-keywords", "5");
    await keywordsListed(page, 5);
    await expect(page.locator("#looks tr[data-look]")).toHaveCount(2);
    await expect(page.locator(`#looks tr[data-look="${baby}"]`)).toHaveAttribute("data-look-status", "fetched");
    await spentToday(page, 37440);

    // A keyword looked around already is gone back to, at no cost.
    await page.locator(`[data-look-open="${baby}"]`).click();
    await expect(page.locator("h1[data-look]")).toHaveText(baby);
    await keywordsListed(page, 5);
    await page.locator(`[data-look-open="${deeper}"]`).click();
    await expect(page.locator("h1[data-look]")).toHaveText(deeper);
    expect(source.calls).toHaveLength(3);

    // Forgotten, a look is gone with its keywords.
    await page.getByRole("button", { name: "Forget this look" }).click();
    await expect(page.getByRole("status")).toContainText("Look forgotten.");
    await expect(page.locator("#looks tr[data-look]")).toHaveCount(1);
    expect((await page.goto(`${studyUrl}/look?keyword=${encodeURIComponent(deeper)}`))?.status()).toBe(404);

    // Taken into the study, a look is a seed with the keywords it has:
    // nothing is fetched again.
    await page.goto(`${studyUrl}/look?keyword=${encodeURIComponent(baby)}`);
    await page.getByRole("button", { name: "Add to the study as a seed" }).click();
    await expect(page.getByRole("status")).toContainText("The look is a seed of the study now.");
    await seedStands(page, baby, "fetched");
    await expect(page.locator(`[data-seed="${baby}"] [data-seed-keywords]`)).toHaveText("5");
    await expect(page.locator("#looks")).toHaveCount(0);
    await keywordsListed(page, 10);
    expect(source.calls).toHaveLength(3);
  } finally {
    await source.stop();
  }
});

// A country the keyword database does not hold (#927): the study is started
// by the country's two letters, once the source said it has keywords there,
// and fetched from Google Ads, which gives search volumes and costs per click
// alone. The page says what was not checked, and where not one keyword
// reaches what makes a main keyword the volume tests are too small to judge:
// neither passed nor failed.
test("a study in a country the keyword database does not hold says what it could not check", async ({ page }) => {
  const source = new FakeDataforseo();
  await source.start();
  const tag = Date.now().toString(36);
  const seed = `arbre a chat ${tag}`;
  try {
    await registerWithEmail(page, uniqueEmail("islander"));
    await page.goto("/research/new");

    // A country no list has: said before any study is started.
    await page.getByLabel("Name").fill(`Nowhere ${tag}`);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByLabel("Country", { exact: true }).fill("zz");
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page).toHaveURL(/error=unknown_study_country/);
    await expect(page.getByRole("alert").first()).toContainText("no keywords for this country");
    await page.goto("/research");
    await expect(page.getByText("No study yet")).toBeVisible();

    await page.goto("/research/new");
    const name = `Cat trees in Martinique ${tag}`;
    await page.getByLabel("Name").fill(name);
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByLabel("Country", { exact: true }).fill("mq");
    await expect(page.getByLabel("Language", { exact: true })).toHaveValue("fr");
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    await expect(page.locator("[data-study-name]")).toHaveText(name);

    await page.getByRole("button", { name: "Fetch the keywords of 1 seed" }).click();
    await seedStands(page, seed, "fetched");
    // Asked of Google Ads, under Martinique's own code.
    expect(source.calls).toEqual([{ keyword: seed, locationCode: MARTINIQUE_CODE, languageCode: "fr" }]);
    // The keyword without any volume is left out.
    const expected = smallMarketKeywordsFor(seed);
    await keywordsListed(page, expected.length);
    await expect(page.locator("[data-keyword]").first()).toHaveAttribute("data-keyword", seed);
    await spentToday(page, 90000);

    // Seventy searches a month at the most: too small to judge, not a no-go.
    await testStands(page, "main_keywords", "too_small");
    await testStands(page, "long_tail", "too_small");
    await expect(page.locator("[data-verdict]")).toHaveAttribute("data-verdict", "incomplete");
    await expect(page.locator("[data-verdict]")).toContainText("Too small to judge");
    await expect(page.locator('[data-test="main_keywords"] [data-test-numbers]')).toContainText("has 70 searches a month");
    await expect(page.locator('[data-unchecked="difficulty"]')).toContainText("Difficulty was not checked");
    await expect(page.locator('[data-unchecked="intent"]')).toContainText("What the searcher is after was not checked");

    // The list says the same.
    await page.goto("/research");
    await expect(page.getByRole("row").filter({ hasText: name })).toContainText("Too small to judge");
  } finally {
    await source.stop();
  }
});
