//! The source side: collections read in `_id` order through snapshot sessions.

use crate::{DOCUMENT, Session, connect, decode, encode, mongo_error, to_json};
use bson::{Bson, Document, doc};
use mongodb::action::Action;
use mongodb::sync::ClientSession;
use std::collections::HashSet;
use weftcheck_core::adapter::{RowSink, Source};
use weftcheck_core::model::{CanonicalType, Dataset, Table, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub struct MongoSource {
    s: Session,
    ep: Endpoint,
    snap: Option<ClientSession>,
    /// Collections whose `_id` values were checked to share one BSON type.
    checked: HashSet<String>,
}

/// The `_id` column; sources are read in `_id` order, so it must be the source key.
pub(crate) fn id_index(t: &TargetPlan, side: &Table) -> Result<usize> {
    let i = side.columns.iter().position(|c| c.name == "_id");
    match i {
        Some(i) if side.columns[i].ty != CanonicalType::Opaque => Ok(i),
        _ => Err(Error::precondition(format!(
            "collection {:?} has no _id of one BSON type",
            t.source.name
        ))),
    }
}

/// `low < _id <= high`, with the bounds in `_id`'s BSON type.
pub(crate) fn id_range(t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>) -> Result<Document> {
    let c = &t.source.columns[id_index(t, &t.source)?];
    let bound = |v: &[Value]| -> Result<Bson> {
        let v = v.first().ok_or_else(|| Error::internal("empty key"))?;
        encode(v, c)
            .map_err(Error::internal)?
            .ok_or_else(|| Error::internal("NULL key"))
    };
    let mut cond = Document::new();
    if let Some(l) = low {
        cond.insert("$gt", bound(l)?);
    }
    if let Some(h) = high {
        cond.insert("$lte", bound(h)?);
    }
    Ok(if cond.is_empty() {
        doc! {}
    } else {
        doc! { "_id": cond }
    })
}

/// Only the fields the target reads, unless it reads `document`, which needs them all.
fn projection(t: &TargetPlan) -> Option<Document> {
    let cols: Vec<_> = t.reads.iter().map(|&i| &t.source.columns[i]).collect();
    if cols.iter().any(|c| c.native == DOCUMENT) {
        return None;
    }
    Some(cols.iter().map(|c| (c.name.clone(), Bson::Int32(1))).collect())
}

/// A document as a row of `table`'s columns; only `reads` are filled (all when `None`).
pub(crate) fn row(table: &Table, reads: Option<&[usize]>, d: &Document) -> Result<Vec<Value>> {
    let mut out = vec![Value::Null; table.columns.len()];
    for (i, c) in table.columns.iter().enumerate() {
        if reads.is_some_and(|r| !r.contains(&i)) {
            continue;
        }
        out[i] = if c.native == DOCUMENT {
            let typed: HashSet<&str> = table
                .columns
                .iter()
                .filter(|c| c.native != DOCUMENT)
                .map(|c| c.name.as_str())
                .collect();
            let rest: Document = d
                .iter()
                .filter(|(k, _)| !typed.contains(k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if rest.is_empty() {
                Value::Null
            } else {
                Value::Json(to_json(&Bson::Document(rest)))
            }
        } else {
            decode(d.get(&c.name), c, &|| format!("{}.{}", table.name, c.name))?
        };
    }
    Ok(out)
}

impl MongoSource {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MongoSource {
            s: connect(ep)?,
            ep: ep.clone(),
            snap: None,
            checked: HashSet::new(),
        })
    }

    fn ctx(&self) -> String {
        format!("source {}", self.ep.describe())
    }

    fn key(&self, t: &TargetPlan) -> Result<()> {
        if t.source_key != [id_index(t, &t.source)?] {
            return Err(Error::precondition(format!(
                "MongoDB collection {:?} is read in _id order: its source key must be _id",
                t.source.name
            )));
        }
        Ok(())
    }

    /// Range queries on `_id` match one BSON type only: other `_id`s would be skipped. Checked once per collection
    /// per snapshot, inside it, so a document of another type added after a check cannot pass verification unseen.
    fn check_id_type(&mut self, t: &TargetPlan) -> Result<()> {
        if self.checked.contains(&t.source.name) {
            return Ok(());
        }
        let native = t.source.columns[id_index(t, &t.source)?].native.clone();
        let other = self
            .s
            .db
            .collection::<Document>(&t.source.name)
            .find_one(doc! { "_id": { "$not": { "$type": &native } } })
            .projection(doc! { "_id": 1 })
            .optional(self.snap.as_mut(), |f, s| f.session(s))
            .run()
            .map_err(|e| mongo_error(e, &self.ctx()))?;
        if other.is_some() {
            return Err(Error::precondition(format!(
                "collection {:?} has _id values of more than one BSON type (not only {native}): their order is not \
                 well defined",
                t.source.name
            ))
            .with_hint("declare _id's bsonType in a validator and fix the documents that differ"));
        }
        self.checked.insert(t.source.name.clone());
        Ok(())
    }

    fn read(
        &mut self,
        t: &TargetPlan,
        filter: Document,
        limit: Option<usize>,
        snapshot: bool,
        sink: RowSink,
    ) -> Result<()> {
        let ctx = self.ctx();
        let mut own;
        let session = if snapshot {
            self.snap
                .as_mut()
                .ok_or_else(|| Error::internal("scan outside a snapshot"))?
        } else {
            own = self
                .s
                .client
                .start_session()
                .snapshot(true)
                .run()
                .map_err(|e| mongo_error(e, &ctx))?;
            &mut own
        };
        let coll = self.s.db.collection::<Document>(&t.source.name);
        let mut find = coll.find(filter).sort(doc! { "_id": 1 });
        if let Some(n) = limit {
            find = find.limit(i64::try_from(n).unwrap_or(i64::MAX));
        }
        if let Some(p) = projection(t) {
            find = find.projection(p);
        }
        let mut cursor = find.session(&mut *session).run().map_err(|e| mongo_error(e, &ctx))?;
        while let Some(d) = cursor.next(session) {
            let d = d.map_err(|e| mongo_error(e, &ctx))?;
            sink(row(&t.source, Some(&t.reads), &d)?)?;
        }
        Ok(())
    }
}

impl Source for MongoSource {
    fn discover(&mut self) -> Result<Dataset> {
        crate::catalog::discover(&self.s, &self.ctx())
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        self.key(t)?;
        self.check_id_type(t)?;
        let filter = id_range(t, after, None)?;
        let mut rows = Vec::new();
        self.read(t, filter, Some(limit), false, &mut |r| {
            rows.push(r);
            Ok(())
        })?;
        Ok(rows)
    }

    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool> {
        self.key(t)?;
        Ok(true)
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.checked.clear();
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

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        self.key(t)?;
        self.check_id_type(t)?;
        let filter = id_range(t, low, high)?;
        self.read(t, filter, None, true, sink)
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
