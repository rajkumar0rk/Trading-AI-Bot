"use strict";
const $ = id => document.getElementById(id);
const el = (tag, text, cls) => {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = String(text);
    if (cls) node.className = cls;
    return node;
};
const money = n => Number.isFinite(n) ? new Intl.NumberFormat("en-US", {style:"currency",currency:"USD",maximumFractionDigits:2}).format(n) : "—";
const number = n => Number.isFinite(n) ? n.toLocaleString("en-US") : "—";
function rows(parent, pairs) {
    const dl=el("dl");
    for (const [label,value] of pairs) {
        dl.append(el("dt",label),el("dd",value));
    }
    parent.append(dl);
}
function marketCard(s) {
    const card=el("article");
    card.append(el("h3",s.symbol));
    const m=s.market,p=s.paper,d=s.decisions;
    card.append(el("p","Market: "+m.status,m.status==="observing"?"good":"warn"));
    if(m.status==="observing") {
        rows(card,[["Last trade (not a quote)",money(m.price)],["Source",m.source],["Snapshot age",number(m.age_seconds)+" s"]]);
        const table=el("table");
        const h=el("tr");
        ["Frame","Bars","Trend","RSI"].forEach(v=>h.append(el("th",v)));
        table.append(h);
        for(const f of m.frames) {
            const tr=el("tr");
            [f.minutes+"m",number(f.closed_bars),f.trend??"warming up",Number.isFinite(f.rsi14)?f.rsi14.toFixed(1):"—"].forEach(v=>tr.append(el("td",v)));
            table.append(tr);
        }
        card.append(table);
    }
    card.append(el("h4","Paper account"),el("p","Feed: "+p.status,p.status==="observing"?"good":"warn"));
    if(p.status!=="unavailable") {
        rows(card,[["Balance",money(p.balance)],["Last marked equity",money(p.equity)],["Realized net PNL",money(p.net_pnl)],["Wins / losses",number(p.wins)+" / "+number(p.losses)],["Fees / funding estimate",money(p.fees)+" / "+money(p.funding_estimate)],["Max marked drawdown",Number.isFinite(p.drawdown_fraction)?(p.drawdown_fraction*100).toFixed(2)+"%":"—"],["Quote gaps / exposed",number(p.gaps)+" / "+number(p.gaps_with_position)],["Risk halted",p.halted?"Yes":"No"],["Position",p.position?p.position.side+" · "+number(p.position.quantity):"Flat"]]);
        if(p.position) rows(card,[["Entry",money(p.position.entry)],["Stop",money(p.position.stop)],["Target",money(p.position.target)]]);
    }
    card.append(el("h4","AI decisions · 7 days"));
    if(d.status==="available") rows(card,[["Completed",number(d.counts.completed)],["Agreements",number(d.counts.agreements)],["Disagreements",number(d.counts.disagreements)],["Failed / stale",number(d.counts.failed)+" / "+number(d.counts.stale)]]);
    else card.append(el("p","Decision history unavailable","warn"));
    return card;
}
function render(data) {
    $("markets").replaceChildren(...data.symbols.map(marketCard));
    const q=$("quota");
    q.replaceChildren();
    if(data.quota.status!=="available") {q.append(el("p","Quota ledger unavailable","warn"));return;}
    if(!data.quota.models.length) {q.append(el("p","No recorded requests in this window"));return;}
    const t=el("table"),h=el("tr");
    ["Provider / model","Requests","Reserved or charged tokens","Failed / unknown"].forEach(v=>h.append(el("th",v)));
    t.append(h);
    for(const m of data.quota.models) {
        const tr=el("tr");
        [m.provider+" / "+m.model,number(m.requests),number(m.charged_tokens),number(m.failed_or_unknown)].forEach(v=>tr.append(el("td",v)));
        t.append(tr);
    }
    q.append(t);
}
async function refresh() {
    try {
        const res=await fetch("/api/status",{cache:"no-store",signal:AbortSignal.timeout(4000)});
        if(!res.ok)throw new Error("unavailable");
        const data=await res.json();
        render(data);
        $("connection").textContent="Local API reachable · "+new Date().toLocaleTimeString();
        $("connection").className="good";
    } catch {
        $("connection").textContent="Dashboard data unavailable — last values removed";
        $("connection").className="warn";
        $("markets").replaceChildren();
        $("quota").replaceChildren();
    } finally {setTimeout(()=>{if(document.hidden){scheduleHidden();}else{refresh();}},5000);}
}
function scheduleHidden(){setTimeout(()=>document.hidden?scheduleHidden():refresh(),5000);}
refresh();
