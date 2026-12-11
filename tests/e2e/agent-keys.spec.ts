import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { createTenant, uniqueTenant } from "./tenants";

// An assistant's way into the dashboard: a user makes an agent key for one
// shop with two permissions, sees its token once, and an MCP client that
// presents it reads the shop and prepares a change, which waits as a
// proposal for a person. The page shows what the key asked for; withdrawn,
// the key is turned away. config/e2e.toml turns the server on.

test("a user makes an agent key, an assistant reads and prepares through it, and it is withdrawn", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("agent"));
  const shop = uniqueTenant("Agent");
  await createTenant(page, shop.name);
  await page.goto(`/t/${shop.slug}/products`);
  await page.getByLabel("Name").fill("Gants");
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created.");
  const productId = new URL(page.url()).pathname.split("/").at(-1)!;

  const ask = (token: string | null, body: unknown) =>
    page.request.post("/mcp", {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
      data: body,
    });
  const call = async (token: string, name: string, args: unknown) => {
    const answer = await ask(token, { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
    expect(answer.status()).toBe(200);
    const result = (await answer.json()).result;
    return { refused: result.isError as boolean, text: result.content[0].text as string };
  };
  // Without a key the server says nothing.
  expect((await ask(null, { jsonrpc: "2.0", id: 1, method: "ping" })).status()).toBe(401);

  // From the account page to the keys.
  await page.goto("/auth/account");
  await page.getByRole("link", { name: "Manage your agent keys" }).click();
  await expect(page).toHaveURL(/\/auth\/agent-keys$/);
  await expect(page.getByText("No key yet.")).toBeVisible();
  await expect(page.locator("[data-mcp-address]")).toHaveText("/mcp");

  // The shops come from a read model, which trails the shop's creation.
  const form = page.locator("[data-agent-key-form]");
  await expect(form).toBeVisible({ timeout: 15_000 });

  // Nothing ticked is no key.
  await form.getByLabel("Label").fill("Claude");
  await form.getByRole("button", { name: "Make the key" }).click();
  await expect(page.getByRole("alert")).toContainText("A key covers one to twenty shops");

  await form.getByLabel("Label").fill("Claude");
  const grants = form.locator("[data-agent-key-shop]").filter({ hasText: shop.name });
  await grants.getByRole("checkbox", { name: /^products:read/ }).check();
  await grants.getByRole("checkbox", { name: /^proposals:prepare/ }).check();
  await form.getByRole("button", { name: "Make the key" }).click();
  await expect(page.getByRole("status")).toContainText("Key made.");
  const token = (await page.locator("[data-agent-key-token]").textContent())?.trim() ?? "";
  expect(token).toMatch(/^mk_/);
  const key = page.locator("[data-agent-key]");
  await expect(key).toHaveAttribute("data-agent-key-state", "active");
  await expect(key.locator("[data-agent-key-covers]")).toContainText(`${shop.name}: products:read, proposals:prepare`);
  await expect(key).toContainText("never used");
  // Shown once.
  await page.reload();
  await expect(page.locator("[data-agent-key-token]")).toHaveCount(0);

  // The assistant says hello, and reads what the key covers.
  const hello = await ask(token, {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "e2e", version: "1" } },
  });
  expect(hello.status()).toBe(200);
  expect((await hello.json()).result.serverInfo.name).toBe("timada");
  expect((await ask(token, { jsonrpc: "2.0", method: "notifications/initialized" })).status()).toBe(202);
  const listed = await (await ask(token, { jsonrpc: "2.0", id: 2, method: "tools/list" })).json();
  expect(listed.result.tools.map((tool: { name: string }) => tool.name)).toContain("propose_product_change");

  const shops = await call(token, "list_shops", {});
  expect(JSON.parse(shops.text).shops).toEqual([
    { slug: shop.slug, name: shop.name, permissions: ["products:read", "proposals:prepare"] },
  ]);
  const product = await call(token, "get_product", { shop: shop.slug, product_id: productId });
  expect(JSON.parse(product.text).name).toBe("Gants");
  // The sales were not given to the key.
  const sales = await call(token, "sales_report", { shop: shop.slug });
  expect(sales.refused).toBe(true);
  expect(sales.text).toContain("does not cover orders:read");

  // A change it prepares waits for a person, under the key's name.
  const prepared = await call(token, "propose_product_change", {
    shop: shop.slug,
    product_id: productId,
    name: "Gants moto",
    reason: "The keyword has more searches.",
  });
  expect(prepared.refused).toBe(false);
  expect(JSON.parse(prepared.text).status).toBe("waiting");
  await page.goto(`/t/${shop.slug}/proposals`);
  await expect(page.locator("[data-proposal-status=waiting]").first()).toBeVisible({ timeout: 15_000 });
  await expect(page.locator("main")).toContainText("Agent Claude");
  await expect(page.locator("main")).toContainText("Gants moto");
  await page.goto(`/t/${shop.slug}/products/${productId}`);
  await expect(page.getByRole("heading", { level: 1 })).toContainText("Gants");
  await expect(page.getByRole("heading", { level: 1 })).not.toContainText("Gants moto");

  // What it asked for is on its page.
  await page.goto("/auth/agent-keys");
  await expect(key.locator("[data-agent-key-calls]")).toHaveAttribute("data-agent-key-calls", "4");
  await key.getByText("Its last calls").click();
  await expect(key.locator("[data-agent-key-log]")).toContainText("propose_product_change");
  await expect(key.locator("[data-agent-key-log]")).toContainText("sales_report");
  await expect(key.locator("[data-agent-key-log]")).toContainText("refused");

  // The key is given the sales, and may spend: the token the assistant
  // holds stays, and its next call reads the change.
  await expect(key.locator("[data-agent-key-changed]")).toHaveCount(0);
  await key.getByText("Change what it may do").click();
  const change = key.locator("[data-agent-key-change]");
  const changed = change.locator("[data-agent-key-shop]").filter({ hasText: shop.name });
  await expect(changed.getByRole("checkbox", { name: /^products:read/ })).toBeChecked();
  await expect(changed.getByRole("checkbox", { name: /^orders:read/ })).not.toBeChecked();
  await changed.getByRole("checkbox", { name: /^orders:read/ }).check();
  await changed.getByRole("checkbox", { name: /^proposals:prepare/ }).uncheck();
  await change.getByRole("checkbox", { name: /^This key may spend/ }).check();
  await change.getByRole("button", { name: "Save changes" }).click();
  await expect(page.getByRole("status")).toContainText("Key changed.");
  await expect(key.locator("[data-agent-key-covers]")).toContainText(`${shop.name}: products:read, orders:read`);
  await expect(key.locator("[data-agent-key-spends]")).toHaveAttribute("data-agent-key-spends", "yes");
  await expect(key.locator("[data-agent-key-changed]")).toBeVisible();
  expect((await call(token, "sales_report", { shop: shop.slug })).refused).toBe(false);
  const taken = await call(token, "propose_product_change", { shop: shop.slug, product_id: productId, name: "Gants cuir", reason: "x" });
  expect(taken.refused).toBe(true);
  // Its log keeps the calls made before, and goes on.
  await page.reload();
  await expect(key.locator("[data-agent-key-calls]")).toHaveAttribute("data-agent-key-calls", "6");
  // Nothing ticked is no key: it stays as it was.
  await key.getByText("Change what it may do").click();
  await changed.getByRole("checkbox", { name: /^products:read/ }).uncheck();
  await changed.getByRole("checkbox", { name: /^orders:read/ }).uncheck();
  await change.getByRole("button", { name: "Save changes" }).click();
  await expect(page.getByRole("alert")).toContainText("A key covers one to twenty shops");
  await expect(key.locator("[data-agent-key-covers]")).toContainText(`${shop.name}: products:read, orders:read`);

  // Withdrawn: turned away.
  await key.getByRole("button", { name: "Withdraw" }).click();
  await expect(page.getByRole("status")).toContainText("Key withdrawn.");
  await expect(key).toHaveAttribute("data-agent-key-state", "withdrawn");
  expect((await ask(token, { jsonrpc: "2.0", id: 3, method: "ping" })).status()).toBe(401);
});

// Many products in one call: one proposal a product, read and answered
// together as a batch, with the assistant's reason said once.
test("an assistant prepares a batch for many products, and the owner answers it together", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("batch"));
  const shop = uniqueTenant("Batch");
  await createTenant(page, shop.name);
  const products: string[] = [];
  for (const name of ["Gants", "Casque"]) {
    await page.goto(`/t/${shop.slug}/products`);
    await page.getByLabel("Name").fill(name);
    await page.getByRole("button", { name: "Create product" }).click();
    await expect(page.getByRole("status")).toContainText("Product created.");
    products.push(new URL(page.url()).pathname.split("/").at(-1)!);
  }

  await page.goto("/auth/agent-keys");
  const form = page.locator("[data-agent-key-form]");
  await expect(form).toBeVisible({ timeout: 15_000 });
  await form.getByLabel("Label").fill("Claude");
  const grants = form.locator("[data-agent-key-shop]").filter({ hasText: shop.name });
  await grants.getByRole("checkbox", { name: /^products:read/ }).check();
  await grants.getByRole("checkbox", { name: /^proposals:prepare/ }).check();
  await form.getByRole("button", { name: "Make the key" }).click();
  const token = (await page.locator("[data-agent-key-token]").textContent())?.trim() ?? "";

  const answer = await page.request.post("/mcp", {
    headers: { Authorization: `Bearer ${token}` },
    data: {
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: {
        name: "propose_product_changes",
        arguments: {
          shop: shop.slug,
          reason: "Titles for the launch keywords.",
          changes: [
            { product_id: products[0], meta_title: "Gants moto été" },
            { product_id: products[1], meta_title: "Casque moto léger" },
            { product_id: "nope", meta_title: "Rien" },
          ],
        },
      },
    },
  });
  const said = JSON.parse((await answer.json()).result.content[0].text);
  expect(said.prepared).toHaveLength(2);
  expect(said.left_out).toHaveLength(1);

  // The list names the batch, with how many of it wait.
  const batch = page.locator(`[data-proposal-batch-row="${said.batch_id}"]`);
  await page.goto(`/t/${shop.slug}/proposals`);
  await expect(batch.locator("[data-proposal-batch-waiting]")).toHaveAttribute("data-proposal-batch-waiting", "2", { timeout: 15_000 });
  await expect(batch).toContainText("Titles for the launch keywords.");
  await expect(page.getByRole("link", { name: "Part of a batch" })).toHaveCount(2);

  // Read alone: the reason once, its rows, and one answer for all.
  await batch.getByRole("link", { name: "Read the batch" }).click();
  await expect(page.locator("[data-proposal-batch-reason]")).toHaveText("Titles for the launch keywords.");
  await expect(page.locator("[data-proposal]")).toHaveCount(2);
  await page.getByRole("button", { name: "Approve all shown" }).click();
  await expect(page.getByRole("status")).toContainText("2 approved");
  await expect(page).toHaveURL(new RegExp(`batch=${said.batch_id}`));
  await expect(page.locator("[data-proposals-empty]")).toHaveText("Nothing of this batch waits any more.", { timeout: 15_000 });

  // Each product took its own.
  await page.goto(`/t/${shop.slug}/products/${products[1]}`);
  await expect(page.getByLabel("Search engines' title")).toHaveValue("Casque moto léger", { timeout: 15_000 });
});

// A discount an assistant proposes is created only once the owner approves
// it, through the command the discounts page uses.
test("an assistant proposes a discount code, and the owner approves it into the shop", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("promo"));
  const shop = uniqueTenant("Promo");
  await createTenant(page, shop.name);

  await page.goto("/auth/agent-keys");
  const form = page.locator("[data-agent-key-form]");
  await expect(form).toBeVisible({ timeout: 15_000 });
  await form.getByLabel("Label").fill("Claude");
  const grants = form.locator("[data-agent-key-shop]").filter({ hasText: shop.name });
  await grants.getByRole("checkbox", { name: /^discounts:read/ }).check();
  await grants.getByRole("checkbox", { name: /^proposals:prepare/ }).check();
  await form.getByRole("button", { name: "Make the key" }).click();
  const token = (await page.locator("[data-agent-key-token]").textContent())?.trim() ?? "";

  const call = async (name: string, args: unknown) => {
    const answer = await page.request.post("/mcp", {
      headers: { Authorization: `Bearer ${token}` },
      data: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } },
    });
    const result = (await answer.json()).result;
    return { refused: result.isError as boolean, text: result.content[0].text as string };
  };
  // Neither a percentage nor an amount is no discount.
  const empty = await call("propose_discount", { shop: shop.slug, code: "noel10", reason: "x" });
  expect(empty.refused).toBe(true);
  expect(empty.text).toContain("give either a percentage or an amount off");
  const prepared = await call("propose_discount", {
    shop: shop.slug,
    code: "noel10",
    percent: "10",
    ends: "2030-12-24",
    reason: "A code for the newsletter.",
  });
  expect(prepared.refused).toBe(false);
  expect((await call("list_discounts", { shop: shop.slug })).text).toBe('{"discounts":[]}');

  // It waits, as a new code, with what it would take off and until when.
  await page.goto(`/t/${shop.slug}/proposals`);
  await expect(page.locator("[data-proposal-status=waiting]")).toHaveCount(1, { timeout: 15_000 });
  await expect(page.locator("[data-proposal]")).toContainText("New discount code");
  await page.locator("[data-proposal]").getByRole("link", { name: "NOEL10" }).click();
  await expect(page.getByLabel("Percentage off")).toHaveValue("10");
  await expect(page.getByLabel("Last day")).toHaveValue("2030-12-24");
  // The owner makes it fifteen, and says yes.
  await page.getByLabel("Percentage off").fill("15");
  await page.getByRole("button", { name: "Approve", exact: true }).click();
  await expect(page.locator("[data-proposal-status]").first()).toHaveAttribute("data-proposal-status", /approved|applied/);

  // The shop holds the code, at what the owner left it.
  await page.goto(`/t/${shop.slug}/discounts`);
  await expect(page.locator("main")).toContainText("NOEL10", { timeout: 15_000 });
  await expect(page.locator("main")).toContainText("15 %");
  const held = JSON.parse((await call("list_discounts", { shop: shop.slug })).text).discounts;
  expect(held).toHaveLength(1);
  expect(held[0].percent).toBe("15");
  expect(held[0].ends).toBe("2030-12-24");
});
