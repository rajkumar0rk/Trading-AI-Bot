#!/usr/bin/env python3
"""Delta India Demo-only account checks and guarded one-shot execution.

No live hostname, redirects, automatic retry, leverage changes or background
order worker. Use a dedicated Demo subaccount. An uncertain send blocks further
sends in this journal. This is not an autonomous trading system.
"""
import argparse
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import sqlite3
import time
import urllib.request
from decimal import Decimal, InvalidOperation, ROUND_FLOOR, ROUND_CEILING

BASE = "https://cdn-ind.testnet.deltaex.org"
CONTRACT = {"BTCUSD": Decimal("0.001"), "ETHUSD": Decimal("0.01")}
D = Decimal


class Rejected(Exception):
    pass


def require(ok, message):
    if not ok:
        raise Rejected(message)


def number(value):
    require(not isinstance(value, bool), "invalid number")
    try:
        n = D(str(value))
    except (InvalidOperation, ValueError):
        raise Rejected("invalid number") from None
    require(n.is_finite() and abs(n) <= D("1e12"), "invalid number")
    return n


def identity(value):
    n = number(value)
    require(n > 0 and n == n.to_integral_value(), "invalid identity")
    return int(n)


def sign(secret, method, stamp, path, query="", body=""):
    return hmac.new(secret.encode(), (method+stamp+path+query+body).encode(),
                    hashlib.sha256).hexdigest()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise Rejected("redirect prohibited")


class Client:
    def __init__(self, key, secret, endpoint):
        require(endpoint == BASE, "explicit India Demo endpoint required")
        require(bool(key and secret), "Demo credentials required")
        self.key, self.secret = key, secret
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def request(self, method, path, query="", payload=None):
        require(method == "GET" or (method == "POST" and path == "/v2/orders" and not query),
                "unsupported operation")
        require(re.fullmatch(r"/v2/[A-Za-z0-9_/-]+", path) is not None,
                "invalid API path")
        require(not query or query == "?state=open,pending&page_size=100", "invalid query")
        if method == "POST":
            require(os.environ.get("AI_DEMO_WRITE") == "YES", "Demo write gate closed")
            require(isinstance(payload, dict), "missing order")
        else:
            require(payload is None, "GET body forbidden")
        body = "" if payload is None else json.dumps(payload, separators=(",", ":"), allow_nan=False)
        stamp = str(int(time.time()))
        req = urllib.request.Request(BASE+path+query, method=method,
            data=body.encode() if payload is not None else None,
            headers={"api-key": self.key, "timestamp":stamp,
                     "signature":sign(self.secret,method,stamp,path,query,body),
                     "Accept":"application/json","Content-Type":"application/json",
                     "User-Agent":"Trading-AI-Bot-Demo"})
        try:
            with self.opener.open(req, timeout=5) as response:
                require(response.geturl() == BASE+path+query, "unexpected endpoint")
                raw = response.read(1048577)
            require(len(raw)<=1048576, "response too large")
            data=json.loads(raw)
            require(isinstance(data,dict) and data.get("success") is True
                    and "result" in data, "unsuccessful or invalid response")
            return data
        except Exception:
            # Never echo response bodies, credentials or raw transport errors.
            raise Rejected("Demo request failed or outcome unknown; do not retry a write") from None

    def get(self,path,query=""):
        return self.request("GET",path,query)


def rows(response):
    require(isinstance(response.get("result"),list), "invalid list response")
    meta=response.get("meta",{})
    require(isinstance(meta,dict) and meta.get("after") in (None,""), "unverified pagination")
    return response["result"]


def verify_account(client, expected, excluded, symbol):
    require(symbol in CONTRACT and len(set([expected,*excluded]))==3
            and all(isinstance(x,int) and x>0 for x in [expected,*excluded]),
            "dedicated account identity required")
    prefs=client.get("/v2/users/trading_preferences")["result"]
    profile=client.get("/v2/profile")["result"]
    require(identity(prefs["user_id"])==expected==identity(profile["id"]), "account mismatch")
    require(prefs.get("default_auto_topup") is False and profile.get("margin_mode")=="isolated"
            and prefs.get("margin_mode","isolated")=="isolated", "isolated margin/topup unverified")
    positions=rows(client.get("/v2/positions/margined"))
    require(all(number(p["size"])==0 for p in positions), "account not flat")
    require(not rows(client.get("/v2/orders","?state=open,pending&page_size=100")), "active orders exist")
    wallet=rows(client.get("/v2/wallet/balances"))
    usd=[x for x in wallet if x.get("asset_symbol")=="USD"]
    require(len(usd)==1, "USD wallet ambiguous")
    available=number(usd[0]["available_balance"])
    require(available>0, "insufficient Demo balance")
    p=client.get("/v2/products/"+symbol)["result"]
    require(p.get("symbol")==symbol and p.get("state")=="live"
            and p.get("trading_status")=="operational"
            and number(p["contract_value"])==CONTRACT[symbol], "product mismatch")
    pid=identity(p["id"])
    tick=number(p["tick_size"])
    require(tick>0, "invalid tick size")
    lev=client.get(f"/v2/products/{pid}/orders/leverage")["result"]
    require(identity(lev["product_id"])==pid and number(lev["leverage"])==1,
            "M10 initial smoke requires verified 1x leverage")
    fee=number(p["taker_commission_rate"])
    require(0<=fee<=D("0.01"),"fee unverified")
    return {"product_id":pid,"tick":tick,"available":available,"fee":fee*D("1.18")}


def quote(client,symbol,now_ns):
    result=client.get("/v2/l2orderbook/"+symbol)["result"]
    require(result.get("symbol")==symbol,"book mismatch")
    stamp=identity(result["last_updated_at"])*1000
    require(0<=now_ns()-stamp<=5_000_000_000,"book stale or future")
    buys=result["buy"]; sells=result["sell"]
    require(isinstance(buys,list) and isinstance(sells,list) and buys and sells,
            "book missing")
    bid=max((number(x["price"]),number(x["size"])) for x in buys)
    ask=min((number(x["price"]),number(x["size"])) for x in sells)
    require(0<bid[0]<ask[0] and bid[1]>=1 and ask[1]>=1,"book crossed or insufficient depth")
    t=client.get("/v2/tickers/"+symbol)["result"]
    require(t.get("symbol")==symbol,"ticker mismatch")
    ts=identity(t["timestamp"])
    # Documented REST seconds; accept explicit microsecond timestamps too.
    mark_ns=ts*(1000 if ts>=10**14 else 10**9)
    require(0<=now_ns()-mark_ns<=5_000_000_000,"mark stale or future")
    mark=number(t["mark_price"])
    require(mark>0,"invalid mark")
    return bid[0],ask[0],mark,min(stamp,mark_ns)


def accepted(memory_path,decision_id,now):
    uri=Path(memory_path).resolve(strict=True).as_uri()+"?mode=ro"
    with sqlite3.connect(uri,uri=True,timeout=1) as db:
        row=db.execute("""SELECT d.symbol,d.observed_ns,d.completed_ns,d.context_json,
            a.proposal_json,b.proposal_json,a.provider,b.provider
            FROM memory_decision d JOIN memory_proposal a ON a.decision_id=d.id AND a.role=1
            JOIN memory_proposal b ON b.decision_id=d.id AND b.role=2
            WHERE d.id=? AND d.status='agreement'""",(decision_id,)).fetchone()
    require(row is not None,"accepted decision missing")
    symbol,observed,completed,context,primary,verifier,p1,p2=row
    require(symbol in CONTRACT and p1!=p2 and 0<observed<=completed<now
            and now-observed<=120_000_000_000,"decision stale or invalid")
    c,a,b=map(json.loads,(context,primary,verifier))
    require(c["symbol"]==symbol and c["observed_ns"]==observed
            and c["position"]=={"state":"flat"},"context mismatch")
    require(c["source"] in (("delta","delta_backup") if symbol=="BTCUSD" else ("eth_delta","eth_delta_backup")),"source mismatch")
    ref=number(c["price"])
    require(ref>0 and a["action"] in ("long","short") and a["action"]==b["action"],"action mismatch")
    for proposal in (a,b):
        e,s,t=[number(proposal[k]) for k in ("entry","stop","target")]
        require(e>0 and s>0 and t>0 and abs(e-ref)/ref<=D(".01"),"invalid proposal")
        require(s<e<t if a["action"]=="long" else t<e<s,"invalid levels")
    require(all(abs(number(a[k])-number(b[k]))/ref<=D(".001") for k in ("entry","stop","target")),"disagreement")
    return symbol,observed,ref,a


def prepare(decision,account,book,client_id,now):
    symbol,observed,ref,p=decision
    bid,ask,mark,stamp=book
    require(0<=now-stamp<=5_000_000_000 and 0<=now-observed<=120_000_000_000,"expired plan")
    require(re.fullmatch(r"taib-[a-f0-9]{24}",client_id) is not None,"invalid client ID")
    mid=(bid+ask)/2
    require(abs(mid-ref)/ref<=D(".002") and (ask-bid)/mid<=D(".0002"),"drift or spread exceeds limit")
    long=p["action"]=="long"
    tick=account["tick"]
    def round_price(value,up):
        return (value/tick).to_integral_value(rounding=ROUND_CEILING if up else ROUND_FLOOR)*tick
    # Inward limit and stop/target rounding; never widen planned risk.
    entry=round_price(number(p["entry"]),not long)
    stop=round_price(number(p["stop"]),long)
    target=round_price(number(p["target"]),not long)
    require(stop>0 and target>0 and entry>0,"invalid rounded level")
    if long:
        require(stop<min(bid,mark) and entry>=ask and target>max(entry,ask,mark),"invalid long plan")
    else:
        require(target<min(entry,bid,mark) and entry<=bid and stop>max(ask,mark),"invalid short plan")
    # Bound IOC entry price to 5 bps from book.
    require(abs(entry-(ask if long else bid))/mid<=D(".0005"),"entry limit too far")
    qty=CONTRACT[symbol] # one lot only
    fee=max(account["fee"],D(".00059"))
    slip=D(".0001")
    funding=entry*qty*D(".0005")
    sign=D(1) if long else D(-1)
    stop_fill=stop*(1-sign*slip)
    target_fill=target*(1-sign*slip)
    loss=qty*(sign*(entry-stop_fill)+(entry+stop_fill)*fee)+funding
    reward=qty*(sign*(target_fill-entry)-(entry+target_fill)*fee)-funding
    capital=min(D(100),account["available"])
    require(loss>0 and loss<=capital*D(".01") and reward>=loss*D("1.5"),"risk or reward rejected")
    require(entry*qty*(1+fee)+loss<=capital,"margin rejected")
    return {"product_id":account["product_id"],"size":1,
            "side":"buy" if long else "sell","order_type":"limit_order",
            "limit_price":format(entry,"f"),"time_in_force":"ioc","reduce_only":False,
            "post_only":False,"client_order_id":client_id,
            "bracket_stop_loss_price":format(stop,"f"),
            "bracket_take_profit_price":format(target,"f"),
            "bracket_stop_trigger_method":"mark_price"}


def journal(path):
    db=sqlite3.connect(path,timeout=1,isolation_level=None)
    db.execute("PRAGMA synchronous=FULL")
    db.execute("""CREATE TABLE IF NOT EXISTS attempt(
        slot INTEGER PRIMARY KEY CHECK(slot=1), client_id TEXT NOT NULL,
        decision_id INTEGER NOT NULL, payload TEXT NOT NULL,state TEXT NOT NULL)""")
    return db


def submit_once(client,db,decision_id,payload):
    require(os.environ.get("AI_DEMO_WRITE")=="YES"
            and os.environ.get("AI_DEMO_MANUAL_CONFIRM")=="I_ACCEPT_ONE_DEMO_ORDER",
            "manual Demo authorization required")
    # Exactly one smoke attempt for this dedicated journal, even if rejected.
    db.execute("BEGIN IMMEDIATE")
    try:
        db.execute("INSERT INTO attempt VALUES(1,?,?,?,'unknown')",
                   (payload["client_order_id"],decision_id,json.dumps(payload,separators=(",",":"))))
        db.execute("COMMIT")
    except Exception:
        db.execute("ROLLBACK")
        raise Rejected("journal already contains an attempt; reconcile, never retry") from None
    response=client.request("POST","/v2/orders",payload=payload)
    result=response["result"]
    require(result.get("client_order_id")==payload["client_order_id"]
            and identity(result["product_id"])==payload["product_id"],"ack identity unverified")
    db.execute("UPDATE attempt SET state='acknowledged_not_reconciled' WHERE slot=1")
    return {"status":"acknowledged_not_reconciled","orders_enabled":False,
            "client_order_id":payload["client_order_id"]}


def reconcile(client,db,expected):
    row=db.execute("SELECT client_id,payload FROM attempt WHERE slot=1").fetchone()
    require(row is not None,"no journaled attempt")
    cid,raw=row
    payload=json.loads(raw)
    require(identity(client.get("/v2/profile")["result"]["id"])==expected,"account mismatch")
    result=client.get("/v2/orders/client_order_id/"+cid)["result"]
    require(result.get("client_order_id")==cid and identity(result["product_id"])==payload["product_id"]
            and identity(result["user_id"])==expected and number(result["size"])==1
            and result.get("side")==payload["side"] and result.get("reduce_only") is False,
            "reconcile identity mismatch")
    unfilled=number(result["unfilled_size"])
    require(unfilled in (0,1),"unexpected fill size")
    filled=1-int(unfilled)
    state=result.get("state")
    require(state=="cancelled" or state=="closed" and filled==1,"order not terminal")
    positions=rows(client.get("/v2/positions/margined"))
    active=rows(client.get("/v2/orders","?state=open,pending&page_size=100"))
    nonflat=[p for p in positions if number(p["size"])!=0]
    protected=False
    if nonflat:
        require(len(nonflat)==1 and identity(nonflat[0]["product_id"])==payload["product_id"]
                and filled==1,"unexpected exposure")
        pos=nonflat[0]; size=number(pos["size"]); long=payload["side"]=="buy"
        require(size==(1 if long else -1),"position mismatch")
        liquidation=number(pos["liquidation_price"])
        for o in active:
            if (identity(o["product_id"])==payload["product_id"]
                    and o.get("reduce_only") is True and o.get("side")==("sell" if long else "buy")
                    and number(o["size"])==1 and o.get("stop_order_type")=="stop_loss_order"
                    and o.get("stop_trigger_method")=="mark_price"
                    and o.get("state") in ("open","pending")):
                stop=number(o["stop_price"])
                protected=(stop>=number(payload["bracket_stop_loss_price"]) and stop>liquidation
                           if long else stop<=number(payload["bracket_stop_loss_price"]) and stop<liquidation)
                if protected: break
        require(protected,"STOP NOT VERIFIED: operator must inspect and protect Demo position")
    else:
        require(not active,"flat but active orders remain")
    db.execute("UPDATE attempt SET state=? WHERE slot=1",
               ("open_stop_verified" if nonflat else "terminal_flat",))
    return {"status":"open_stop_verified" if nonflat else "terminal_flat",
            "filled_lots":filled,"orders_enabled":False,"native_stop_verified":protected,
            "take_profit_verified":False,"automatic_execution":False}


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("command",choices=("preflight","preview","submit-once","reconcile"))
    parser.add_argument("--symbol",choices=CONTRACT,default="BTCUSD")
    parser.add_argument("--decision-id",type=int)
    parser.add_argument("--state-dir",type=Path,required=True)
    args=parser.parse_args()
    require(os.environ.get("AI_DEMO_ENABLED")=="true","Demo adapter disabled")
    require(os.environ.get("ORDERS_ENABLED","false")=="false"
            and os.environ.get("TRADING_MODE","paper")=="paper","unsafe application configuration")
    expected=identity(os.environ["EXPECTED_DELTA_DEMO_ACCOUNT_ID"])
    excluded=[identity(os.environ[x]) for x in ("EXCLUDED_DELTA_MAIN_ACCOUNT_ID","EXCLUDED_DELTA_OTHER_ACCOUNT_ID")]
    require(len(set([expected,*excluded]))==3,"account identity collision")
    client=Client(os.environ.get("DELTA_DEMO_API_KEY"),os.environ.get("DELTA_DEMO_API_SECRET"),
                  os.environ.get("DELTA_DEMO_BASE_URL"))
    if args.command=="reconcile":
        require((args.state_dir/"demo-smoke.sqlite3").is_file(),"journal missing")
        result=reconcile(client,journal(args.state_dir/"demo-smoke.sqlite3"),expected)
    else:
        account=verify_account(client,expected,excluded,args.symbol)
        if args.command=="preflight":
            result={"status":"account_checks_passed","symbol":args.symbol,"isolated":True,
                    "flat":True,"leverage":1,"orders_enabled":False,"automatic_execution":False}
        else:
            require(args.decision_id is not None and args.decision_id>0,"decision ID required")
            decision=accepted(args.state_dir/"ai-memory.sqlite3",args.decision_id,time.time_ns())
            require(decision[0]==args.symbol,"symbol mismatch")
            book=quote(client,args.symbol,time.time_ns)
            cid="taib-"+hashlib.sha256(f"{expected}:{args.decision_id}".encode()).hexdigest()[:24]
            payload=prepare(decision,account,book,cid,time.time_ns())
            result={"status":"preview_only","payload":payload,"orders_enabled":False}
            if args.command=="submit-once":
                # No automatic service invokes this. Require owner-exclusive Demo account
                # and a deliberate one-shot manual authorization.
                require(os.environ.get("AI_DEMO_EXCLUSIVE_ACCOUNT")=="YES","exclusive Demo account required")
                require(time.time_ns()-book[3]<=5_000_000_000,"expired quote")
                os.umask(0o077)
                db=journal(args.state_dir/"demo-smoke.sqlite3")
                result=submit_once(client,db,args.decision_id,payload)
    print(json.dumps(result,separators=(",",":")))


if __name__=="__main__":
    try:
        main()
    except Exception as exc:
        # Rejected contains only fixed diagnostic messages; do not leak raw exceptions.
        print("DEMO_BLOCKED:", str(exc) if isinstance(exc,Rejected) else type(exc).__name__,
              file=__import__("sys").stderr)
        raise SystemExit(1)
