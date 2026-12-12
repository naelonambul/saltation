import type { Schemas } from "@saltation/api-client";

import { bank, errorMessage } from "../../../shared/api";
import { newBankTranId, tranDtime, ymd } from "../../../shared/ids";

export type Account = Schemas["AccountItem"];
export type Transaction = Schemas["TransactionItem"];
export type Result<T> = { ok: true; value: T } | { ok: false; message: string };

export function canTransfer(account: Account): boolean {
  return account.account_type === "1" && account.transfer_agree_yn !== "N" && account.account_state !== "09";
}

function connectionError() {
  return { data: undefined, error: { rsp_message: "서버에 연결하지 못했습니다. 잠시 후 다시 시도해 주세요." } };
}

export async function listAccounts(): Promise<Result<Account[]>> {
  const { data, error } = await bank.GET("/v2.0/account/list").catch(connectionError);
  return data ? { ok: true, value: data.res_list } : { ok: false, message: errorMessage(error) };
}

export async function balance(fintechUseNum: string): Promise<Result<string>> {
  const { data, error } = await bank.GET("/v2.0/account/balance/fin_num", {
    params: { query: { bank_tran_id: newBankTranId(), fintech_use_num: fintechUseNum, tran_dtime: tranDtime() } },
  }).catch(connectionError);
  return data ? { ok: true, value: data.balance_amt } : { ok: false, message: errorMessage(error) };
}

export type Page = { rows: Transaction[]; next?: string; balance: string };

/** One page (25 rows) of the last 90 days, newest first. */
export async function history(fintechUseNum: string, cursor?: string): Promise<Result<Page>> {
  const to = new Date();
  const from = new Date(to.getTime() - 90 * 24 * 3600 * 1000);
  const { data, error } = await bank.GET("/v2.0/account/transaction_list/fin_num", {
    params: {
      query: {
        bank_tran_id: newBankTranId(),
        fintech_use_num: fintechUseNum,
        inquiry_type: "A",
        inquiry_base: "D",
        from_date: ymd(from),
        to_date: ymd(to),
        sort_order: "D",
        tran_dtime: tranDtime(),
        ...(cursor ? { befor_inquiry_trace_info: cursor } : {}),
      },
    },
  }).catch(connectionError);
  if (!data) return { ok: false, message: errorMessage(error) };
  return {
    ok: true,
    value: {
      rows: data.res_list,
      next: data.next_page_yn === "Y" ? data.befor_inquiry_trace_info : undefined,
      balance: data.balance_amt,
    },
  };
}
