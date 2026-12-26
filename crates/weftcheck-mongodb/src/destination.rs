//! The destination side: documents and their ledger records in one transaction, the ledger collections
//! (`weftcheck_*`), the run lock (a lease document), snapshot reads.

use crate::source::row;
use crate::{DOCUMENT, Session, connect, encode, from_json, mongo_error};
use bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use mongodb::options::{ReadConcern, WriteConcern};
use mongodb::sync::{ClientSession, Collection};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord};
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, ErrorKind, Result};

pub const LEDGER_FORMAT: i64 = 1;
const META: &str = "weftcheck_meta";
const RUNS: &str = "weftcheck_runs";
const EVENTS: &str = "weftcheck_events";
const BATCHES: &str = "weftcheck_batches";
const REJECTS: &str = "weftcheck_rejects";
const VERIFICATIONS: &str = "weftcheck_verifications";
const LOCK: &str = "weftcheck_lock";
const LEDGER: [&str; 7] = [META, RUNS, EVENTS, BATCHES, REJECTS, VERIFICATIONS, LOCK];

/// The lock expires this long after its last renewal, so a crashed process releases it.
const LEASE_MS: i64 = 60_000;
const RENEW: Duration = Duration::from_secs(15);

/// The run lock: one document in `weftcheck_lock`, renewed by a thread while this process holds it.
struct Lease {
    holder: String,
    lost: Arc<AtomicBool>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    coll: Collection<Document>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = self
            .coll
            .delete_one(doc! { "_id": "lock", "holder": &self.holder })
            .run();
    }
}

pub struct MongoDestination {
    s: Session,
    ep: Endpoint,
    snap: Option<ClientSession>,
    lease: Option<Lease>,
}

/// The server error code, when the error has one.
fn code(e: &mongodb::error::Error) -> Option<i32> {
    use mongodb::error::{ErrorKind as K, WriteFailure};
    match &*e.kind {
        K::Command(c) => Some(c.code),
        K::Write(WriteFailure::WriteError(w)) => Some(w.code),
        K::InsertMany(m) => m.write_errors.as_ref()?.first().map(|w| w.code),
        _ => None,
    }
}

fn json_key(k: &[String]) -> String {
    serde_json::to_string(k).expect("strings serialize")
}

fn parse_key(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings"))
}

fn text(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_string()
}

fn int(d: &Document, k: &str) -> i64 {
    d.get_i64(k).or_else(|_| d.get_i32(k).map(i64::from)).unwrap_or(0)
}

fn time(d: &Document, k: &str) -> String {
    d.get_datetime(k)
        .ok()
        .and_then(|t| t.try_to_rfc3339_string().ok())
        .unwrap_or_default()
}

impl MongoDestination {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MongoDestination {
            s: connect(ep)?,
            ep: ep.clone(),
            snap: None,
            lease: None,
        })
    }

    fn ctx(&self) -> String {
        format!("destination {}", self.ep.describe())
    }

    fn coll(&self, name: &str) -> Collection<Document> {
        self.s.db.collection(name)
    }

    fn now(&self) -> Result<DateTime> {
        self.s.now(&self.ctx())
    }

    fn ledger_exists(&self) -> Result<bool> {
        let names = self
            .s
            .db
            .list_collection_names()
            .run()
            .map_err(|e| mongo_error(e, &self.ctx()))?;
        Ok(names.iter().any(|n| n == RUNS))
    }

    fn find(&self, name: &str, filter: Document, sort: Document) -> Result<Vec<Document>> {
        let ctx = self.ctx();
        self.coll(name)
            .find(filter)
            .sort(sort)
            .run()
            .map_err(|e| mongo_error(e, &ctx))?
            .map(|d| d.map_err(|e| mongo_error(e, &ctx)))
            .collect()
    }

    fn insert(&self, name: &str, d: Document) -> Result<()> {
        self.coll(name)
            .insert_one(d)
            .run()
            .map_err(|e| mongo_error(e, &self.ctx()))?;
        Ok(())
    }

    /// A row as a document: `_id` and the typed columns, then the fields of `document`. NULL is an absent field.
    fn document(&self, t: &TargetPlan, row: &[Value]) -> Result<Document> {
        let row_error = |m: String| Error::new(ErrorKind::RowError, format!("{}: {m}", t.name));
        let mut d = Document::new();
        let mut rest = None;
        for (cp, v) in t.columns.iter().zip(row) {
            if cp.column.native == DOCUMENT {
                rest = Some(v);
                continue;
            }
            if let Some(b) = encode(v, &cp.column).map_err(|m| row_error(format!("column {:?}: {m}", cp.name)))? {
                d.insert(cp.name.clone(), b);
            }
        }
        if let Some(Value::Json(j)) = rest {
            let Bson::Document(extra) = from_json(j).map_err(row_error)? else {
                return Err(row_error("`document` must be a JSON object".into()));
            };
            for (k, v) in extra {
                if t.dest.columns.iter().any(|c| c.name == k) {
                    return Err(row_error(format!(
                        "`document` names field {k:?}, which is a typed column of the collection"
                    )));
                }
                d.insert(k, v);
            }
        }
        Ok(d)
    }

    fn insert_batch(
        &self,
        s: &mut ClientSession,
        t: &TargetPlan,
        docs: Vec<Document>,
        rejects: &[Reject],
        b: &BatchRecord,
    ) -> Result<()> {
        let ctx = format!("{}, collection {}", self.ctx(), t.name);
        let err = |e| mongo_error(e, &ctx);
        // The lock is still ours: another process takes it only after the lease expired.
        if let Some(l) = &self.lease {
            let held = self
                .coll(LOCK)
                .find_one(doc! { "_id": "lock", "holder": &l.holder })
                .session(&mut *s)
                .run()
                .map_err(err)?;
            if held.is_none() || l.lost.load(Ordering::SeqCst) {
                return Err(Error::precondition(
                    "this process lost the destination's run lock (its lease expired); nothing of this batch was written",
                ));
            }
        }
        if !docs.is_empty() {
            self.coll(&t.name)
                .insert_many(docs)
                .session(&mut *s)
                .run()
                .map_err(err)?;
        }
        let low = b.low.as_deref().map_or(Bson::Null, |k| Bson::String(json_key(k)));
        self.coll(BATCHES)
            .insert_one(doc! {
                "_id": { "run_id": &b.run_id, "target": &b.target, "seq": b.seq },
                "run_id": &b.run_id, "target": &b.target, "seq": b.seq,
                "low_key": low, "high_key": json_key(&b.high),
                "rows_read": b.read, "rows_written": b.written, "rows_filtered": b.filtered,
                "rows_rejected": b.rejected, "fingerprint": &b.fingerprint,
            })
            .session(&mut *s)
            .run()
            .map_err(err)?;
        if !rejects.is_empty() {
            let docs = rejects.iter().map(|r| {
                doc! {
                    "run_id": &b.run_id, "target": &b.target, "seq": b.seq,
                    "source_key": json_key(&r.key), "message": &r.message,
                }
            });
            self.coll(REJECTS)
                .insert_many(docs)
                .session(&mut *s)
                .run()
                .map_err(err)?;
        }
        Ok(())
    }
}

impl Destination for MongoDestination {
    fn discover(&mut self) -> Result<Dataset> {
        crate::catalog::discover(&self.s, &self.ctx())
    }

    fn lock(&mut self) -> Result<()> {
        if self.lease.is_some() {
            return Ok(());
        }
        let ctx = self.ctx();
        let coll = self.coll(LOCK);
        let holder = ObjectId::new().to_hex();
        // Takes a missing or expired lock in one statement (expiry by the server's clock); a lock held by a live
        // process makes the upsert insert a duplicate _id.
        let now = self.now()?;
        let taken = coll
            .update_one(
                doc! { "_id": "lock", "expires": { "$lt": now } },
                vec![
                    doc! { "$set": { "holder": { "$literal": &holder }, "expires": { "$add": ["$$NOW", LEASE_MS] } } },
                ],
            )
            .upsert(true)
            .run();
        match taken {
            Ok(_) => {}
            Err(e) if code(&e) == Some(11000) => {
                return Err(
                    Error::precondition("another Weftcheck process is running against this destination").with_hint(
                        "the lock is a lease in weftcheck_lock, renewed while its process runs: it expires a minute \
                         after that process ends",
                    ),
                );
            }
            Err(e) => return Err(mongo_error(e, &ctx)),
        }
        let lost = Arc::new(AtomicBool::new(false));
        let (stop, rx) = mpsc::channel::<()>();
        let thread = {
            let (coll, holder, lost) = (coll.clone(), holder.clone(), lost.clone());
            std::thread::spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(RENEW) {
                    let renewed = coll
                        .update_one(
                            doc! { "_id": "lock", "holder": &holder },
                            vec![doc! { "$set": { "expires": { "$add": ["$$NOW", LEASE_MS] } } }],
                        )
                        .run();
                    // A failed renewal is retried; a lock that is no longer ours is lost for good.
                    if renewed.is_ok_and(|r| r.matched_count == 0) {
                        lost.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            })
        };
        self.lease = Some(Lease {
            holder,
            lost,
            stop: Some(stop),
            thread: Some(thread),
            coll,
        });
        Ok(())
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let ctx = self.ctx();
        let existing: HashSet<String> = self
            .s
            .db
            .list_collection_names()
            .run()
            .map_err(|e| mongo_error(e, &ctx))?
            .into_iter()
            .collect();
        for name in LEDGER {
            if !existing.contains(name) {
                match self.s.db.create_collection(name).run() {
                    // 48: created meanwhile by another process.
                    Err(e) if code(&e) != Some(48) => return Err(mongo_error(e, &ctx)),
                    _ => {}
                }
            }
        }
        match self
            .coll(META)
            .insert_one(doc! { "_id": "format", "format": LEDGER_FORMAT })
            .run()
        {
            Err(e) if code(&e) != Some(11000) => return Err(mongo_error(e, &ctx)),
            _ => {}
        }
        let formats: Vec<i64> = self
            .find(META, doc! {}, doc! {})?
            .iter()
            .map(|d| int(d, "format"))
            .collect();
        if formats != [LEDGER_FORMAT] {
            return Err(Error::ledger(format!(
                "ledger {META} has format {formats:?}; this Weftcheck reads format {LEDGER_FORMAT}"
            )));
        }
        Ok(())
    }

    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        if !self.ledger_exists()? {
            return Ok(Vec::new());
        }
        Ok(self
            .find(RUNS, doc! {}, doc! { "created_at": 1, "_id": 1 })?
            .iter()
            .map(|d| RunRecord {
                run_id: text(d, "_id"),
                created_at: time(d, "created_at"),
                spec_hash: text(d, "spec_hash"),
                plan_hash: text(d, "plan_hash"),
                spec_text: text(d, "spec_text"),
                tool_version: text(d, "tool_version"),
                source: text(d, "source"),
                destination: text(d, "destination"),
                fingerprint_key: text(d, "fingerprint_key"),
            })
            .collect())
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        Ok(self
            .find(EVENTS, doc! { "run_id": run_id }, doc! { "at": 1, "_id": 1 })?
            .iter()
            .map(|d| EventRecord {
                run_id: text(d, "run_id"),
                at: time(d, "at"),
                event: text(d, "event"),
                target: d.get_str("target").ok().map(String::from),
                detail: text(d, "detail"),
            })
            .collect())
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        self.find(BATCHES, doc! { "run_id": run_id, "target": target }, doc! { "seq": 1 })?
            .iter()
            .map(|d| {
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq: int(d, "seq"),
                    low: d.get_str("low_key").ok().map(parse_key).transpose()?,
                    high: parse_key(&text(d, "high_key"))?,
                    read: int(d, "rows_read"),
                    written: int(d, "rows_written"),
                    filtered: int(d, "rows_filtered"),
                    rejected: int(d, "rows_rejected"),
                    fingerprint: text(d, "fingerprint"),
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        self.find(REJECTS, doc! { "run_id": run_id, "target": target }, doc! {})?
            .iter()
            .map(|d| parse_key(&text(d, "source_key")))
            .collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let now = self.now()?;
        self.insert(
            RUNS,
            doc! {
                "_id": &r.run_id, "created_at": now, "spec_hash": &r.spec_hash, "plan_hash": &r.plan_hash,
                "spec_text": &r.spec_text, "tool_version": &r.tool_version, "source": &r.source,
                "destination": &r.destination, "fingerprint_key": &r.fingerprint_key,
            },
        )
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let now = self.now()?;
        let target = e.target.as_deref().map_or(Bson::Null, |t| Bson::String(t.into()));
        self.insert(
            EVENTS,
            doc! { "run_id": &e.run_id, "at": now, "event": &e.event, "target": target, "detail": &e.detail },
        )
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let now = self.now()?;
        self.insert(
            VERIFICATIONS,
            doc! { "run_id": run_id, "at": now, "outcome": outcome, "report": report_json },
        )
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let one = self
            .coll(table)
            .find_one(doc! {})
            .projection(doc! { "_id": 1 })
            .run()
            .map_err(|e| mongo_error(e, &self.ctx()))?;
        Ok(one.is_none())
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        let docs = rows.iter().map(|r| self.document(t, r)).collect::<Result<Vec<_>>>()?;
        let ctx = self.ctx();
        let mut s = self.s.client.start_session().run().map_err(|e| mongo_error(e, &ctx))?;
        s.start_transaction()
            .read_concern(ReadConcern::snapshot())
            .write_concern(WriteConcern::majority())
            .run()
            .map_err(|e| mongo_error(e, &ctx))?;
        match self.insert_batch(&mut s, t, docs, rejects, b) {
            Ok(()) => s.commit_transaction().run().map_err(|e| mongo_error(e, &ctx)),
            Err(e) => {
                let _ = s.abort_transaction().run();
                Err(e)
            }
        }
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.snap = Some(
            self.s
                .client
                .start_session()
                .snapshot(true)
                .run()
                .map_err(|e| mongo_error(e, &ctx))?,
        );
        Ok(())
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.snap = None;
        Ok(())
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let ctx = self.ctx();
        let pick: Vec<usize> = t
            .columns
            .iter()
            .map(|cp| t.dest.columns.iter().position(|c| c.name == cp.name))
            .collect::<Option<_>>()
            .ok_or_else(|| Error::internal("a planned column is not in the collection"))?;
        let coll = self.coll(&t.name);
        let s = self
            .snap
            .as_mut()
            .ok_or_else(|| Error::internal("scan outside a snapshot"))?;
        let mut cursor = coll
            .find(doc! {})
            .session(&mut *s)
            .run()
            .map_err(|e| mongo_error(e, &ctx))?;
        while let Some(d) = cursor.next(s) {
            let d = d.map_err(|e| mongo_error(e, &ctx))?;
            let full = row(&t.dest, None, &d)?;
            sink(pick.iter().map(|&i| full[i].clone()).collect())?;
        }
        Ok(())
    }

    fn dangling(
        &mut self,
        child: &TargetPlan,
        child_columns: &[String],
        parent: &TargetPlan,
        parent_columns: &[String],
    ) -> Result<u64> {
        let ctx = self.ctx();
        let present: Document = child_columns
            .iter()
            .map(|c| (c.clone(), Bson::Document(doc! { "$ne": Bson::Null })))
            .collect();
        let lets: Document = child_columns
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("v{i}"), Bson::String(format!("${c}"))))
            .collect();
        let equal: Vec<Bson> = parent_columns
            .iter()
            .enumerate()
            .map(|(i, p)| Bson::Document(doc! { "$eq": [format!("${p}"), format!("$$v{i}")] }))
            .collect();
        let pipeline = vec![
            doc! { "$match": present },
            doc! { "$lookup": {
                "from": &parent.name, "let": lets,
                "pipeline": [{ "$match": { "$expr": { "$and": equal } } }, { "$limit": 1 }, { "$project": { "_id": 1 } }],
                "as": "weftcheck_parent",
            } },
            doc! { "$match": { "weftcheck_parent": { "$size": 0 } } },
            doc! { "$count": "n" },
        ];
        let coll = self.coll(&child.name);
        let s = self
            .snap
            .as_mut()
            .ok_or_else(|| Error::internal("dangling outside a snapshot"))?;
        let mut cursor = coll
            .aggregate(pipeline)
            .session(&mut *s)
            .run()
            .map_err(|e| mongo_error(e, &ctx))?;
        let n = match cursor.next(s) {
            Some(d) => int(&d.map_err(|e| mongo_error(e, &ctx))?, "n"),
            None => 0,
        };
        Ok(n as u64)
    }

    fn query_scalar(&mut self, _sql: &str) -> Result<Value> {
        Err(Error::precondition("MongoDB cannot run [[invariant]] SQL queries"))
    }

    fn reconnect(&mut self) -> Result<()> {
        self.snap = None;
        self.s = connect(&self.ep)?;
        Ok(())
    }
}
