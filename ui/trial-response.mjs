// Invoked by the opt-in Rust integration test on a private synthetic store.
// The ephemeral URL stays off the command line. All requests go to the actual server.
import { chromium } from "@playwright/test"
import { readFileSync } from "node:fs"

const { url, finding, answer } = JSON.parse(readFileSync(0, "utf8"))
const target = new URL(url)
if (target.protocol !== "http:" || target.hostname !== "127.0.0.1" ||
    !["fix", "not_useful"].includes(answer) || !target.port || !target.hash || !/^[a-f0-9]{64}$/.test(finding)) throw Error("Invalid test pins")
const browser = await chromium.launch()
try {
  const context = await browser.newContext({serviceWorkers:"block"})
  await context.route("**/*", route =>
    new URL(route.request().url()).origin === target.origin ? route.continue() : route.abort())
  const page = await context.newPage()
  await page.goto(url)
  await page.getByRole("button", { name: "Decision inbox", exact: true }).click()
  const card = page.locator("section.feedback-card").filter({has: page.getByLabel("Response for " + finding)})
  await card.getByLabel("Response for " + finding).selectOption(answer)
  await card.getByLabel("Response reason for " + finding).fill("Synthetic capacity repair")
  await card.getByLabel("Active review seconds for " + finding).fill("42")
  await card.getByRole("button", { name: "Record response" }).click()
  await page.getByText((answer === "fix" ? "Fix" : "Not useful") + " · 42 seconds", {exact:true}).waitFor()
} finally {
  await browser.close()
}
