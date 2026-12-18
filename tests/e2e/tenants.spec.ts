import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { ADMIN_NAME, ADMIN_STATE } from "./fixtures";
import { invite } from "./invitations";
import { createTenant, uniqueTenant } from "./tenants";

// Tenants: self-service creation, the tenant's own page, and the platform
// administration (status, suspend, resume).

/// How many nodes the suite runs against: three behind the balancer with
/// `make e2e.cluster`, one otherwise.
const NODES = Number(process.env.E2E_NODES ?? 1);

test("a user creates a tenant, owns it and renames it", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  await expect(page.getByText("You do not belong to any tenant yet.")).toBeVisible();

  const { name, slug } = uniqueTenant("Acme Shop");
  await page.getByRole("link", { name: "Create a tenant" }).click();
  await expect(page).toHaveURL(/\/tenants\/new$/);
  await expect(page.getByLabel("Slug")).toHaveCount(0);
  await page.getByLabel("Name").fill(`  ${name.toUpperCase()}  `);
  await page.getByRole("button", { name: "Create tenant" }).click();

  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?`));
  await expect(page.getByRole("status")).toContainText("Tenant created.");
  await expect(page.getByRole("heading", { name: name.toUpperCase() })).toBeVisible();
  await expect(page.getByText("/t/" + slug)).toBeVisible();
  await expect(page.locator("dd", { hasText: "owner" })).toBeVisible();
  await expect(page.locator("[data-tenant-status]")).toHaveAttribute("data-tenant-status", "active");

  // Owners rename.
  await page.getByLabel("Name").fill("Acme Corporation");
  await page.getByRole("button", { name: "Rename" }).click();
  await expect(page.getByRole("status")).toContainText("Tenant renamed.");
  await expect(page.getByRole("heading", { name: "Acme Corporation" })).toBeVisible();

  // The home page lists it (read model, so it may lag a moment).
  await page.goto("/");
  await expect(page.getByRole("link", { name: "Acme Corporation" })).toBeVisible({ timeout: 15_000 });

  // The same name again: the slug is taken, so the new tenant gets a suffix.
  await createTenant(page, name);
  await expect(page).toHaveURL(new RegExp(`/t/${slug}-[a-z0-9]{5}\\?`));
  await expect(page.getByRole("heading", { name })).toBeVisible();

  // An empty name is refused and the form comes back.
  await page.goto("/tenants/new");
  await page.getByLabel("Name").fill("   ");
  await page.getByRole("button", { name: "Create tenant" }).click();
  await expect(page).toHaveURL(/\/tenants\/new\?error=invalid_name/);
  await expect(page.getByRole("alert").first()).toContainText("between 1 and 80");
});

test("an owner moves the tenant to another address and the one it left leads there", async ({ browser }) => {
  const ownerContext = await browser.newContext();
  const page = await ownerContext.newPage();
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Working Name");
  await createTenant(page, name);
  const taken = uniqueTenant("Taken");
  await createTenant(page, taken.name);

  // Renaming leaves the address where it is.
  await page.goto(`/t/${slug}`);
  await page.getByLabel("Name").fill("Final Name");
  await page.getByRole("button", { name: "Rename" }).click();
  await expect(page.getByRole("status")).toContainText("Tenant renamed.");
  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?`));
  await expect(page.getByLabel("Address")).toHaveValue(slug);

  // An address another tenant holds, or one that is no slug, is refused.
  await page.getByLabel("Address").fill(taken.slug);
  await page.getByRole("button", { name: "Change the address" }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?error=slug_taken`));
  await expect(page.getByRole("alert").first()).toContainText("already taken");
  await page.getByLabel("Address").fill("no good");
  await page.getByRole("button", { name: "Change the address" }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?error=invalid_slug`));

  // A tab opened before the move.
  const oldTab = await ownerContext.newPage();
  await oldTab.goto(`/t/${slug}`);

  // The move: typed with capitals, kept lowercased.
  const moved = uniqueTenant("Final Name").slug;
  await page.getByLabel("Address").fill(moved.toUpperCase());
  await page.getByRole("button", { name: "Change the address" }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${moved}\\?`));
  await expect(page.getByRole("status")).toContainText("Address changed.");
  await expect(page.getByLabel("Address")).toHaveValue(moved);
  await expect(page.locator("[data-former-addresses]")).toContainText(`/t/${slug} until`);

  // The address it left: the same page, where the tenant is now.
  await page.goto(`/t/${slug}/members?from=bookmark`);
  await expect(page).toHaveURL(new RegExp(`/t/${moved}/members\\?from=bookmark$`));

  // A form sent from the tab opened before the move still arrives.
  await oldTab.getByLabel("Name").fill("Sent From An Old Tab");
  await oldTab.getByRole("button", { name: "Rename" }).click();
  await expect(oldTab).toHaveURL(new RegExp(`/t/${moved}\\?`));
  await expect(oldTab.getByRole("status")).toContainText("Tenant renamed.");
  await expect(oldTab.getByRole("heading", { name: "Sent From An Old Tab" })).toBeVisible();

  // The home page links to where it is now (read model, so it may lag a moment).
  await page.goto("/");
  await expect(page.locator(`a[href="/t/${moved}"]`).first()).toBeVisible({ timeout: 15_000 });

  // Who is no member learns nothing of the move.
  const strangerContext = await browser.newContext();
  const stranger = await strangerContext.newPage();
  await registerWithEmail(stranger, uniqueEmail("stranger"));
  const refused = await stranger.request.get(`/t/${slug}`, { maxRedirects: 0 });
  expect(refused.status()).toBe(403);

  // The address it left is held for it: a tenant of that name gets a suffix.
  await createTenant(page, name);
  await expect(page).toHaveURL(new RegExp(`/t/${slug}-[a-z0-9]{5}\\?`));

  await ownerContext.close();
  await strangerContext.close();
});

test("only members see a tenant", async ({ browser }) => {
  const ownerContext = await browser.newContext();
  const owner = await ownerContext.newPage();
  await registerWithEmail(owner, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Private");
  await createTenant(owner, name);
  await expect(owner).toHaveURL(new RegExp(`/t/${slug}`));

  const strangerContext = await browser.newContext();
  const stranger = await strangerContext.newPage();
  await registerWithEmail(stranger, uniqueEmail("stranger"));
  expect((await stranger.goto(`/t/${slug}`))?.status()).toBe(403);
  expect((await stranger.goto(`/t/${uniqueTenant("nobody").slug}`))?.status()).toBe(404);
  expect((await stranger.goto("/admin/tenants"))?.status()).toBe(403);

  await ownerContext.close();
  await strangerContext.close();
});

test("root opens a tenant it is no member of, as an owner", async ({ browser }) => {
  const ownerContext = await browser.newContext();
  const owner = await ownerContext.newPage();
  const ownerName = uniqueEmail("owner");
  await registerWithEmail(owner, ownerName);
  const { name, slug } = uniqueTenant("Open Shop");
  await createTenant(owner, name);
  await expect(owner).toHaveURL(new RegExp(`/t/${slug}`));

  const rootContext = await browser.newContext({ storageState: ADMIN_STATE });
  const root = await rootContext.newPage();
  expect((await root.goto(`/t/${slug}`))?.status()).toBe(200);
  await expect(root.getByRole("heading", { name })).toBeVisible();
  await expect(root.locator("dd", { hasText: "owner" })).toBeVisible();

  // It holds no seat: the members are the shop's own.
  // The owner's name comes from the read model, which trails the store.
  await expect(async () => {
    expect((await root.goto(`/t/${slug}/members`))?.status()).toBe(200);
    await expect(root.getByRole("row", { name: ownerName })).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 15_000 });
  await expect(root.getByRole("row", { name: ADMIN_NAME })).toHaveCount(0);

  // What an owner does, root does.
  expect((await root.goto(`/t/${slug}/roles`))?.status()).toBe(200);
  await expect(root.getByRole("button", { name: "Define role" })).toBeVisible();

  await ownerContext.close();
  await rootContext.close();
});

test("the administrator sees a tenant active, suspends and resumes it", async ({ browser }) => {
  const ownerContext = await browser.newContext();
  const owner = await ownerContext.newPage();
  await registerWithEmail(owner, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Quiet Shop");
  await createTenant(owner, name);
  await expect(owner).toHaveURL(new RegExp(`/t/${slug}`));
  await owner.goto(`/t/${slug}/members`);
  await invite(owner, uniqueEmail("invitee"), "owner");

  const adminContext = await browser.newContext({ storageState: ADMIN_STATE });
  const admin = await adminContext.newPage();
  await admin.goto("/");
  await admin.getByRole("link", { name: "Tenants" }).click();
  await expect(admin).toHaveURL(/\/admin\/tenants$/);
  const row = admin.getByRole("row", { name });
  await admin.getByLabel("Search tenants").fill(slug);
  await admin.getByRole("button", { name: "Search" }).click();
  await expect(row).toBeVisible({ timeout: 15_000 });
  await expect(row.locator("[data-tenant-status]")).toHaveText("Active");

  // Suspend: offline for the owner, its storefronts disconnected.
  await row.getByRole("link", { name }).click();
  await expect(admin.getByRole("heading", { name })).toBeVisible();
  // The invitation the owner sent is still waiting (read model, so it may lag).
  await expect(admin.locator("[data-pending-invitations]")).toHaveText("1 pending invitation", { timeout: 15_000 });
  await admin.getByLabel("Reason").fill("unpaid invoices");
  await admin.getByRole("button", { name: "Suspend tenant" }).click();
  await expect(admin.getByRole("status")).toContainText("Tenant suspended.");
  await expect(admin.locator("[data-tenant-status]")).toContainText("Suspended: unpaid invoices");
  await owner.goto(`/t/${slug}`);
  await expect(owner.getByRole("alert").filter({ hasText: "suspended by the platform" })).toContainText("unpaid invoices");
  await expect(owner.locator("[data-tenant-status]")).toHaveAttribute("data-tenant-status", "suspended");

  // The platform sets how much disk the tenant's pictures may take.
  await expect(admin.locator("[data-tenant-pictures]")).toContainText("the platform's default");
  await admin.getByLabel("Quota, in MiB").fill("2048");
  await admin.getByRole("button", { name: "Set the quota" }).click();
  await expect(admin.getByRole("status")).toContainText("Picture quota set.");
  await expect(admin.locator("[data-tenant-pictures]")).toHaveText("0 B of 2.1 GB");
  await admin.getByLabel("Quota, in MiB").fill("");
  await admin.getByRole("button", { name: "Set the quota" }).click();
  await expect(admin.getByRole("status")).toContainText("back on the platform's default");

  // Resume: back online on the next visit.
  await admin.getByRole("button", { name: "Resume tenant" }).click();
  await expect(admin.getByRole("status")).toContainText("Tenant resumed.");
  await expect(admin.locator("[data-tenant-status]")).toContainText("Active");
  await owner.goto(`/t/${slug}`);
  await expect(owner.locator("[data-tenant-status]")).toHaveAttribute("data-tenant-status", "active");

  // The node's own page: serving, on its own or in touch with the other
  // nodes. Its facts are the `dd`s: on a cluster the other nodes' rows carry
  // the same attributes.
  await admin.getByRole("link", { name: "This node" }).click();
  await expect(admin).toHaveURL(/\/admin\/cluster$/);
  if (NODES === 1) {
    await expect(admin.locator("dd[data-node]")).toHaveText("single node");
  } else {
    await expect(admin.locator("dd[data-node]")).toHaveText(new RegExp(`^node [0-${NODES - 1}] of ${NODES}$`));
    await expect(admin.locator("tr[data-node]").filter({ hasText: "in touch" })).toHaveCount(NODES - 1);
  }
  await expect(admin.locator("[data-node-state]")).toHaveText("Serving");
  await expect(admin.locator("[data-workers]")).toHaveAttribute("data-workers-troubled", "0");
  await expect(admin.locator("[data-workers]")).toContainText("running");
  await expect(admin.locator("dd[data-given-up]")).toHaveAttribute("data-given-up", "0");
  await expect(admin.locator("[data-checkouts-queued]")).toHaveAttribute("data-checkouts-queued", "0");

  await ownerContext.close();
  await adminContext.close();
});

test("an owner deletes a shop that holds nothing, at once, and makes another at its address", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Mistake Shop");
  await createTenant(page, name);
  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?`));

  // The name must be typed as it is written.
  const deletion = page.locator("[data-shop-deletion]");
  await deletion.getByLabel("To confirm, type what the shop is called").fill("something else");
  await deletion.getByRole("button", { name: "Delete the shop" }).click();
  await expect(page).toHaveURL(/error=name_not_confirmed/);
  await expect(page.getByRole("alert").first()).toContainText("as it is written");

  await deletion.getByLabel("To confirm, type what the shop is called").fill(name);
  await deletion.getByRole("button", { name: "Delete the shop" }).click();
  await expect(page).toHaveURL(/\/\?message=/);
  await expect(page.getByRole("status")).toContainText(`${name} is deleted.`);
  await expect(async () => {
    await page.goto("/");
    await expect(page.getByRole("link", { name })).toHaveCount(0);
  }).toPass({ timeout: 15_000 });
  const gone = await page.goto(`/t/${slug}`);
  expect(gone?.status()).toBe(404);

  // Its address is its owner's to make a shop at again.
  await createTenant(page, name);
  await expect(page).toHaveURL(new RegExp(`/t/${slug}\\?`));
});

test("a shop with something published goes offline when its deletion is asked, until its owner keeps it", async ({ browser }) => {
  const ownerContext = await browser.newContext();
  const owner = await ownerContext.newPage();
  await registerWithEmail(owner, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Leaving Shop");
  await createTenant(owner, name);
  await owner.goto(`/t/${slug}/pages`);
  await owner.getByRole("link", { name: "New page" }).click();
  await owner.locator("#page-title").fill("About");
  await owner.locator("#page-body").fill("We sell things.");
  await owner.getByRole("button", { name: "Save draft" }).click();
  await expect(owner.getByRole("status")).toContainText("Draft saved.");
  await owner.getByRole("button", { name: "Publish" }).click();
  await expect(owner.getByRole("status")).toContainText("Published");

  // The page is published in the read model a moment later: until then the
  // shop would go at once.
  await owner.goto(`/t/${slug}/pages`);
  await expect(owner.locator("[data-page=about]")).toHaveAttribute("data-page-status", "Published", { timeout: 15_000 });

  await owner.goto(`/t/${slug}`);
  const deletion = owner.locator("[data-shop-deletion]");
  await deletion.getByLabel("To confirm, type what the shop is called").fill(name);
  await deletion.getByRole("button", { name: "Delete the shop" }).click();
  await expect(owner.getByRole("status")).toContainText("The shop is offline and will be deleted on");
  await expect(owner.locator("[data-shop-closing]")).toContainText("This shop will be deleted on");
  await expect(owner.locator("[data-tenant-status]")).toHaveAttribute("data-tenant-status", "closing");
  await expect(owner.locator("[data-shop-deletion]")).toHaveCount(0);

  // Offline: nothing in it changes.
  await owner.getByLabel("Name").fill("Another name");
  await owner.getByRole("button", { name: "Rename" }).click();
  await expect(owner).toHaveURL(/error=tenant_closing/);

  // The administrator sees it waiting.
  const adminContext = await browser.newContext({ storageState: ADMIN_STATE });
  const admin = await adminContext.newPage();
  await admin.goto(`/admin/tenants?q=${slug}`);
  const row = admin.getByRole("row", { name });
  await expect(row.locator("[data-tenant-status]")).toHaveText("Being deleted", { timeout: 15_000 });

  // The owner keeps it: online again, as it was.
  await owner.goto(`/t/${slug}`);
  await owner.locator("[data-shop-closing]").getByRole("button", { name: "Keep the shop" }).click();
  await expect(owner.getByRole("status")).toContainText("The shop is kept, and online again.");
  await expect(owner.locator("[data-shop-closing]")).toHaveCount(0);
  await expect(owner.locator("[data-tenant-status]")).toHaveAttribute("data-tenant-status", "active");

  // What an administrator asks, the owner cannot take back.
  await admin.goto(`/admin/tenants?q=${slug}`);
  await admin.getByRole("row", { name }).getByRole("link", { name }).click();
  const adminDeletion = admin.locator("[data-tenant-deletion]");
  await adminDeletion.getByLabel("To confirm, type what the tenant is called").fill(name);
  await adminDeletion.getByRole("button", { name: "Delete tenant" }).click();
  await expect(admin.getByRole("status")).toContainText("The tenant is offline and will be deleted on");
  await expect(admin.locator("[data-tenant-status]")).toContainText("Being deleted");
  await owner.goto(`/t/${slug}`);
  await expect(owner.locator("[data-shop-closing]")).toContainText("An administrator of the platform asked for it.");
  await expect(owner.locator("[data-shop-closing]").getByRole("button")).toHaveCount(0);
  await adminDeletion.getByRole("button", { name: "Keep the tenant" }).click();
  await expect(admin.getByRole("status")).toContainText("The tenant is kept.");
  await expect(admin.locator("[data-tenant-status]")).toContainText("Active");

  await ownerContext.close();
  await adminContext.close();
});
