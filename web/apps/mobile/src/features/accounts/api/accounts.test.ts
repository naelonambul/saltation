import { beforeEach, expect, it, vi } from "vitest";

import { bank } from "../../../shared/api";
import { type Account, balance, canTransfer, history, listAccounts } from "./accounts";

vi.mock(import("../../../shared/api"), async (importOriginal) => {
  const api = await importOriginal();
  return { ...api, bank: { ...api.bank, GET: vi.fn() } };
});

const get = vi.mocked(bank.GET);
beforeEach(() => get.mockReset());

it.each([
  ["account list", listAccounts],
  ["balance", () => balance("123")],
  ["initial history", () => history("123")],
  ["next page", () => history("123", "42")],
] as const)("returns a visible error for an offline %s request", async (_, read) => {
  get.mockRejectedValueOnce(new TypeError("offline"));
  await expect(read()).resolves.toEqual({ ok: false, message: "서버에 연결하지 못했습니다. 잠시 후 다시 시도해 주세요." });
});

it("keeps other balances available if one request fails", async () => {
  get.mockRejectedValueOnce(new TypeError("offline"));
  get.mockResolvedValueOnce({ response: new Response(), data: { balance_amt: "0" } });
  const [failed, available] = await Promise.all([balance("123"), balance("456")]);
  expect(failed.ok).toBe(false);
  expect(available).toEqual({ ok: true, value: "0" });
});

it("offers only eligible demand accounts for withdrawals", () => {
  const demand: Account = {
    fintech_use_num: "123", account_alias: "입출금", bank_code_std: "998", bank_name: "살테이션은행",
    account_num_masked: "123***", account_holder_name: "김", account_type: "1", transfer_agree_yn: "Y", account_state: "01",
  };
  const accounts: Account[] = [
    { ...demand, account_type: "2" },
    { ...demand, account_type: "4" },
    { ...demand, account_state: "09" },
    { ...demand, transfer_agree_yn: "N" },
    demand,
  ];
  expect(accounts.filter(canTransfer)).toEqual([demand]);
});
