// The dashboard workflow end to end, in a real browser against a real server and real SQLite databases:
// setup, connections, a migration edited in the Studio, a confirmed run with verification, reports, history,
// schedules, monitoring, users, audit, settings, roles and sign-out. Every page is scanned with axe (WCAG 2.1 AA)
// in light and dark themes, at desktop and phone widths.
import { expect, test, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { state } from "./server";

const ADMIN = { user: "admin", pass: "correct-horse-battery-1" };
const VIEWER = { user: "viewer1", pass: "first-password-viewer", next: "second-password-viewer" };

test.describe.configure({ mode: "serial" });

async function axe(page: Page, what: string) {
  await page.waitForLoadState("networkidle");
  const r = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
  const found = r.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
  expect(found, `axe on ${what}`).toEqual([]);
}

async function signIn(page: Page, user: string, pass: string) {
  await page.goto("/login");
  await page.getByLabel("Username").fill(user);
  await page.getByLabel("Password", { exact: true }).fill(pass);
  await page.getByRole("button", { name: "Sign in" }).click();
}

const PAGES = ["/", "/connections", "/migrations", "/verification", "/history", "/schedules", "/monitoring", "/users", "/audit", "/settings", "/account", "/ecosystem", "/ecosystem/postgres", "/advisor?source=sqlite&destination=sqlite"];
let migrationUrl = "";

test("an administrator migrates and verifies from the dashboard", async ({ page }) => {
  // ---- first start: the setup token from the server's output creates the administrator
  await page.goto("/");
  await expect(page).toHaveURL(/\/setup$/);
  await axe(page, "setup");
  await page.getByLabel("Setup token").fill(state().token);
  await page.getByLabel("Administrator username").fill(ADMIN.user);
  await page.getByLabel("Password", { exact: true }).fill(ADMIN.pass);
  await page.getByLabel("Repeat password").fill(ADMIN.pass);
  await page.getByRole("button", { name: "Create administrator" }).click();
  await expect(page.getByRole("heading", { name: "Overview", level: 1 })).toBeVisible();
  await expect(page.getByText("Nothing here yet")).toBeVisible();

  // ---- connections
  for (const [name, file] of [
    ["shop", "shop.db"],
    ["warehouse", "warehouse.db"],
  ]) {
    await page.goto("/connections");
    await page.getByRole("button", { name: "New connection" }).click();
    const dialog = page.getByRole("dialog", { name: "New connection" });
    await dialog.getByLabel("Name").fill(name!);
    await dialog.getByLabel("Engine").selectOption("sqlite");
    await dialog.getByLabel("Database file").fill(file!);
    await dialog.getByRole("button", { name: "Create connection" }).click();
    await expect(dialog).toBeHidden();
  }
  await page.goto("/connections");
  await page.getByRole("link", { name: "shop", exact: true }).click();
  await page.getByRole("button", { name: "Test connection" }).click();
  await expect(page.getByText(/Connected: 1 tables/)).toBeVisible();
  // The explorer: metadata through a read-only session, searched and paged on the server.
  await page.getByRole("button", { name: "Read schema" }).click();
  await expect(page.getByText("1–1 of 1 tables")).toBeVisible();
  await page.getByLabel("Find tables").fill("nomatch");
  await page.getByRole("button", { name: "Search" }).click();
  await expect(page.getByText('No table matches "nomatch"')).toBeVisible();
  await page.getByLabel("Find tables").fill("CUST");
  await page.getByRole("button", { name: "Search" }).click();
  await page.getByText(/^customers/).click();
  await axe(page, "schema explorer");
  await expect(page.getByRole("cell", { name: "password_hash" })).toBeVisible(); // columns, never values
  await axe(page, "connection detail");

  // ---- a migration, edited and checked in the Studio by the server's core
  await page.goto("/migrations/new");
  await page.getByLabel("Name").fill("customers");
  await page.getByLabel("Source").selectOption({ label: "shop (sqlite)" });
  await page.getByLabel("Destination").selectOption({ label: "warehouse (sqlite)" });
  await page.getByRole("button", { name: "Create and open the Studio" }).click();
  await expect(page.getByRole("heading", { name: "Transformation Studio" })).toBeVisible();
  await expect(page.getByText("Valid syntax and structure")).toBeVisible();
  const editor = page.getByLabel("Mapping body");
  const body = await editor.inputValue();
  await editor.fill(body + "\n[[target]\nbroken");
  await expect(page.getByText(/problem/)).toBeVisible();
  // The plan refuses a source column that is neither migrated nor ignored (E109), pointing at its line.
  await editor.fill(body);
  await page.getByRole("button", { name: "Plan (dry run)" }).click();
  await expect(page.getByText(/E109 source column customers.password_hash/)).toBeVisible();
  // The column mapper writes the target (same-name columns, password_hash ignored) and plans it.
  await page.getByLabel("Destination table", { exact: true }).selectOption("customers");
  await page.getByLabel("Source table", { exact: true }).selectOption("customers");
  await expect(page.getByLabel("Value for email")).toHaveValue("col:email");
  await page.getByRole("button", { name: "Write the customers target into the mapping" }).click();
  await expect(editor).toHaveValue(/ignore = \["password_hash"\]/);
  await expect(page.getByText("Valid syntax and structure")).toBeVisible();
  await expect(page.getByText("Nothing was written.")).toBeVisible();
  await page.getByRole("button", { name: "Preview 10 rows" }).click();
  await expect(page.getByText("customer1@example.com").first()).toBeVisible();
  await expect(page.getByText(/are hidden/)).toBeVisible(); // masking itself is asserted in the server e2e test
  await expect(page.getByText("argon2-secret-1")).toHaveCount(0);
  await axe(page, "studio");
  await page.getByRole("button", { name: "Save mapping" }).click();
  await expect(page.getByRole("button", { name: "Saved" })).toBeVisible();

  // ---- a run needs the typed name; then it is copied and verified
  await page.getByRole("link", { name: "customers" }).first().click();
  await expect(page.getByRole("heading", { name: "customers", level: 1 })).toBeVisible();
  migrationUrl = page.url();
  await page.getByRole("button", { name: "Run" }).click();
  const confirm = page.getByRole("dialog", { name: "Run customers?" });
  await expect(confirm.getByRole("button", { name: "Start run" })).toBeDisabled();
  await confirm.getByLabel("Type customers to confirm").fill("customers");
  await confirm.getByRole("button", { name: "Start run" }).click();
  await expect(page).toHaveURL(/\/jobs\/\d+$/);
  await expect(page.getByText("Succeeded").first()).toBeVisible({ timeout: 60_000 });
  await expect(page.getByRole("heading", { name: "Verification report" })).toBeVisible();
  await expect(page.getByText("Passed").first()).toBeVisible();
  await axe(page, "job");

  const csv = await page.request.get(await page.getByRole("link", { name: "CSV" }).getAttribute("href").then((h) => h!));
  expect(csv.status()).toBe(200);
  const text = await csv.text();
  expect(text).toContain("customers");
  expect(text).not.toContain("argon2-secret");

  // ---- history, verification center, schedules (never stacked), monitoring
  await page.goto("/history");
  await expect(page.getByRole("link", { name: "#1" })).toBeVisible();
  await page.goto("/verification");
  await expect(page.getByText("Passed").first()).toBeVisible();
  await page.goto(`/schedules?migration=${migrationUrl.split("/").at(-1)}`);
  const sched = page.getByRole("dialog", { name: "New schedule" });
  await sched.getByRole("button", { name: "Create schedule" }).click();
  await expect(page.getByRole("cell", { name: "every day", exact: true })).toBeVisible();
  await page.getByRole("button", { name: /Pause/ }).click();
  await expect(page.getByText("Paused")).toBeVisible();
  await page.goto("/monitoring");
  await expect(page.getByText("batch_committed").first()).toBeVisible();

  // ---- ecosystem and advisor: a matrix cell opens the path's advice; a check reads both connections, writes nothing
  await page.goto("/ecosystem");
  await page.getByRole("region", { name: "Compatibility matrix" }).getByRole("link", { name: "sqlite to sqlite: tested" }).click();
  await expect(page.getByRole("heading", { name: "sqlite → sqlite" })).toBeVisible();
  await page.getByLabel("Source connection").selectOption({ label: "shop" });
  await page.getByLabel("Destination connection").selectOption({ label: "warehouse" });
  await page.getByRole("button", { name: "Check", exact: true }).click();
  await expect(page.getByText(/table(s)? matched by name/)).toBeVisible();

  // ---- administration
  await page.goto("/users");
  await page.getByRole("button", { name: "New user" }).click();
  const nu = page.getByRole("dialog", { name: "New user" });
  await nu.getByLabel("Username").fill(VIEWER.user);
  await nu.getByLabel("Initial password").fill(VIEWER.pass);
  await nu.getByRole("button", { name: "Create user" }).click();
  await expect(page.getByRole("cell", { name: VIEWER.user, exact: true })).toBeVisible();
  await page.goto("/audit");
  await expect(page.getByText("user_create").first()).toBeVisible();
  await page.goto("/settings");
  await expect(page.getByText("HTTPS:")).toContainText("disabled");

  // ---- every page passes axe in both themes and at phone width
  for (const theme of ["light", "dark"]) {
    await page.goto("/");
    const toggle = page.getByRole("button", { name: /Switch to .* theme/ });
    if ((await page.locator("html").getAttribute("data-theme")) !== theme) await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    for (const p of [...PAGES, new URL(migrationUrl).pathname]) {
      await page.goto(p);
      await axe(page, `${p} (${theme})`);
    }
  }
  await page.setViewportSize({ width: 390, height: 844 });
  for (const p of PAGES) {
    await page.goto(p);
    await axe(page, `${p} (phone)`);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${p} fits a phone`).toBe(true);
  }
  await page.getByRole("button", { name: "Open navigation" }).click();
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "History" }).click();
  await expect(page.getByRole("heading", { name: "History", level: 1 })).toBeVisible();
  await expect(page.getByRole("button", { name: "Close navigation" }).first()).toBeHidden();

  await page.getByRole("button", { name: "Open navigation" }).click();
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page).toHaveURL(/\/login/);
  await page.goto("/connections");
  await expect(page).toHaveURL(/\/login\?next=%2Fconnections/);
});

test("a viewer must change the first password and cannot run or administer", async ({ page }) => {
  await signIn(page, VIEWER.user, VIEWER.pass);
  await expect(page).toHaveURL(/\/account\?required=1/);
  await page.getByLabel("Current password").fill(VIEWER.pass);
  await page.getByLabel("New password", { exact: true }).fill(VIEWER.next);
  await page.getByLabel("Repeat new password").fill(VIEWER.next);
  await page.getByRole("button", { name: "Change password" }).click();
  await expect(page.getByText("Password changed.")).toBeVisible();
  await page.goto(migrationUrl);
  await expect(page.getByRole("heading", { name: "customers", level: 1 })).toBeVisible();
  await expect(page.getByRole("button", { name: "Run" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Users" })).toHaveCount(0);
  // The server refuses the API call itself, whatever the page shows.
  const r = await page.request.get("/api/v1/users");
  expect(r.status()).toBe(403);
});
