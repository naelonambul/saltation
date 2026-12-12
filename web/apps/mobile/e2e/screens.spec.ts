import { expect, test, type Page, type Route } from "@playwright/test";

test("login ignores repeat submissions while waiting and unlocks after rejection", async ({ page }) => {
  const attempts: Route[] = [];
  await page.route("**/v2.0/ext/auth/login", (route) => { attempts.push(route); });
  await page.goto("/");
  const phone = page.getByLabel("전화번호");
  const password = page.getByLabel("비밀번호");
  await phone.fill("01012345678");
  await password.fill("wrong-password");
  await page.locator("form").evaluate((form: HTMLFormElement) => {
    form.requestSubmit();
    form.requestSubmit();
  });
  await expect.poll(() => attempts.length).toBe(1);
  await expect(phone).toBeDisabled();
  await expect(password).toBeDisabled();
  await attempts[0]!.fulfill({ status: 401, json: { rsp_message: "거절" } });
  await expect(page.getByRole("alert")).toHaveText("거절");
  await expect(phone).toBeEnabled();
  await expect(password).toBeEnabled();
  expect(attempts).toHaveLength(1);
});

async function openHome(page: Page) {
  await page.addInitScript(() => sessionStorage.setItem("saltation.token", "a".repeat(43)));
  await page.route("**/v2.0/account/list", (route) => route.fulfill({
    json: { res_list: [{ fintech_use_num: "123", account_type: "1", account_alias: "입출금" }] },
  }));
  await page.route("**/v2.0/account/balance/fin_num?*", (route) => route.fulfill({ json: { balance_amt: "100" } }));
  await page.goto("/");
}

test("history loads a cursor once, retries a failed page and appends once", async ({ page }) => {
  const pending: Route[] = [];
  const row = { tran_date: "20261201", tran_time: "120000", tran_amt: "100", after_balance_amt: "100" };
  await page.route("**/v2.0/account/transaction_list/fin_num?*", async (route) => {
    const cursor = new URL(route.request().url()).searchParams.get("befor_inquiry_trace_info");
    if (cursor) {
      expect(cursor).toBe("42");
      pending.push(route);
      return;
    }
    await route.fulfill({ json: {
      balance_amt: "100", res_list: [{ ...row, print_content: "첫 거래" }],
      next_page_yn: "Y", befor_inquiry_trace_info: "42",
    } });
  });
  await openHome(page);
  await page.getByTestId("account-card").click();
  const more = page.getByRole("button", { name: "더 보기" });
  await more.evaluate((button: HTMLButtonElement) => {
    button.click();
    button.click();
  });
  await expect(more).toBeDisabled();
  await expect.poll(() => pending.length).toBe(1);
  await pending[0]!.fulfill({ status: 503, json: { rsp_message: "다시 시도" } });
  await expect(page.getByRole("alert")).toHaveText("다시 시도");
  await more.click();
  await expect.poll(() => pending.length).toBe(2);
  await pending[1]!.fulfill({ json: {
    balance_amt: "100", res_list: [{ ...row, print_content: "다음 거래" }], next_page_yn: "N",
  } });
  await expect(page.getByRole("listitem")).toHaveText([/첫 거래/, /다음 거래/]);
  await expect(more).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(pending).toHaveLength(2);
});

test("transfer counts recipient and memo limits in Unicode characters", async ({ page }) => {
  await openHome(page);
  await page.getByRole("button", { name: "이체하기" }).click();
  await page.getByLabel("받는 계좌번호 (살테이션은행)").fill("456");
  await page.getByLabel("금액(원)").fill("10");
  const name = "김".repeat(19) + "😀";
  const memo = "가".repeat(13) + "😀";
  await page.getByLabel("받는 분").fill(name + "가");
  const next = page.getByRole("button", { name: "다음" });
  await expect(next).toBeDisabled();
  await page.getByLabel("받는 분").fill(name);
  await page.getByLabel("내 통장 표시 (선택)").fill(memo + "나");
  await next.click();
  await expect(page.getByRole("status")).toContainText(name);
  await expect(page.getByLabel("내 통장 표시 (선택)")).toHaveValue(memo);
});
