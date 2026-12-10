import os
import sqlite3
import unittest
from unittest.mock import patch
from demo_adapter import BASE, Client, D, Rejected, prepare, sign, submit_once, journal, verify_account


class Fake:
    def __init__(self):
        self.posts=0
    def get(self,path,query=""):
        data={
            "/v2/users/trading_preferences":{"user_id":2,"default_auto_topup":False},
            "/v2/profile":{"id":2,"margin_mode":"isolated"},
            "/v2/positions/margined":[],
            "/v2/orders":[],
            "/v2/wallet/balances":[{"asset_symbol":"USD","available_balance":"100"}],
            "/v2/products/BTCUSD":{"id":12,"symbol":"BTCUSD","state":"live","trading_status":"operational",
                 "contract_value":"0.001","tick_size":"0.1","taker_commission_rate":"0.0005"},
            "/v2/products/12/orders/leverage":{"product_id":12,"leverage":1},
        }
        return {"success":True,"result":data[path]}
    def request(self,*args,**kwargs):
        self.posts+=1
        raise Rejected("unknown")


class Tests(unittest.TestCase):
    def test_sign_and_fixed_host(self):
        self.assertEqual(sign("key","The quick brown fox jumps over the lazy dog","",""),
                         "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8")
        with self.assertRaises(Rejected):
            Client("key","secret","https://api.india.delta.exchange")
        with patch.dict(os.environ,{"AI_DEMO_WRITE":"NO"}):
            with self.assertRaises(Rejected):
                Client("key","secret",BASE).request("POST","/v2/orders",payload={})

    def test_account_and_plan(self):
        c=Fake()
        a=verify_account(c,2,[1,3],"BTCUSD")
        now=100_000_000_000
        decision=("BTCUSD",now-1,D(50000),{"action":"long","entry":50005,"stop":49500,"target":51200})
        book=(D(50000),D(50005),D(50002),now-1)
        p=prepare(decision,a,book,"taib-"+"a"*24,now)
        self.assertEqual(p["size"],1)
        self.assertEqual(p["bracket_stop_trigger_method"],"mark_price")
        with self.assertRaises(Rejected):
            verify_account(c,2,[2,3],"BTCUSD")
        with self.assertRaises(Rejected):
            prepare(decision,a,(D(49000),D(50005),D(50002),now-1),"taib-"+"a"*24,now)
        with self.assertRaises(Rejected):
            prepare(decision,a,(D(50000),D(50005),D(50002),1),"taib-"+"a"*24,now)

    def test_one_shot_unknown_never_retries(self):
        c=Fake()
        db=journal(":memory:")
        p={"client_order_id":"taib-"+"a"*24}
        with patch.dict(os.environ,{"AI_DEMO_WRITE":"NO","AI_DEMO_MANUAL_CONFIRM":""}):
            with self.assertRaises(Rejected):
                submit_once(c,db,1,p)
        self.assertEqual(c.posts,0)
        with patch.dict(os.environ,{"AI_DEMO_WRITE":"YES","AI_DEMO_MANUAL_CONFIRM":"I_ACCEPT_ONE_DEMO_ORDER"}):
            with self.assertRaises(Rejected):
                submit_once(c,db,1,p)
            self.assertEqual(db.execute("SELECT state FROM attempt").fetchone()[0],"unknown")
            with self.assertRaises(Rejected):
                submit_once(c,db,1,p)
            self.assertEqual(c.posts,1)
        db.close()
