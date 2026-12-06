import { DatabaseSync } from 'node:sqlite';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';

export function openMailbox(home) {
  mkdirSync(home, { recursive: true, mode: 0o700 });
  const db = new DatabaseSync(join(home, 'almux.db'));
  db.exec(`PRAGMA busy_timeout=5000;
    CREATE TABLE IF NOT EXISTS mailbox_sessions (
      profile TEXT NOT NULL, session TEXT NOT NULL, pane TEXT, mux TEXT,
      PRIMARY KEY(profile, session)
    );
    CREATE TABLE IF NOT EXISTS mailbox_items (
      id INTEGER PRIMARY KEY, profile TEXT NOT NULL, sender TEXT NOT NULL,
      recipient TEXT NOT NULL, role TEXT NOT NULL, feature TEXT NOT NULL,
      kind TEXT NOT NULL, body TEXT NOT NULL, created INTEGER NOT NULL DEFAULT(unixepoch()),
      answer TEXT, acknowledged INTEGER, read_at INTEGER
    );
    CREATE INDEX IF NOT EXISTS mailbox_recipient ON mailbox_items(profile,recipient,id);
    CREATE INDEX IF NOT EXISTS mailbox_sender ON mailbox_items(profile,sender,id);`);
  return db;
}

export function text(value, label, limit = 16000) {
  if (typeof value !== 'string' || !value.trim() || value.length > limit)
    throw new Error('Invalid ' + label);
  return value;
}

export function mailbox(db, ctx) {
  const {profile, session} = ctx;
  function origin() {
    return text(session, 'session (start with almux mailbox run)', 256);
  }
  function item(id, allProfiles = false) {
    const row = db.prepare('SELECT * FROM mailbox_items WHERE id=? AND (profile=? OR ?)').get(id, profile, Number(allProfiles));
    if (!row) throw new Error('Mailbox item not found');
    return row;
  }
  return {
    post({body, recipient = 'owner', kind = 'question'}) {
      if (!['question','update'].includes(kind)) throw new Error('Invalid message kind');
      if (recipient !== 'owner' && !db.prepare('SELECT 1 FROM mailbox_sessions WHERE profile=? AND session=?').get(profile, text(recipient,'recipient',256)))
        throw new Error('Unknown recipient session in this profile');
      const result = db.prepare('INSERT INTO mailbox_items(profile,sender,recipient,role,feature,kind,body) VALUES(?,?,?,?,?,?,?)')
        .run(profile,origin(),recipient,ctx.role,ctx.feature,kind,text(body,'body'));
      return {id:Number(result.lastInsertRowid)};
    },
    inbox({allProfiles = false, before = Number.MAX_SAFE_INTEGER} = {}) {
      return db.prepare(`SELECT *, unixepoch()-created AS age_seconds FROM mailbox_items
        WHERE (profile=? OR ?) AND id < ? AND
          ((kind='question' AND answer IS NULL) OR (kind='update' AND read_at IS NULL))
        ORDER BY id DESC LIMIT 100`).all(profile,Number(allProfiles),before);
    },
    reply({id,answer,allProfiles = false}) {
      const row=item(id,allProfiles);
      if (row.kind !== 'question') throw new Error('Only questions accept replies');
      if (row.recipient !== 'owner' && (row.profile !== profile || row.recipient !== origin())) throw new Error('Question addressed to another session');
      // The answer is the pending outbox entry. One conditional write commits both.
      const changed=db.prepare("UPDATE mailbox_items SET answer=? WHERE id=? AND answer IS NULL").run(text(answer,'answer'),id);
      if (!changed.changes && item(id,allProfiles).answer !== answer) throw new Error('Question already answered');
      return {id,answered:true};
    },
    read({id,allProfiles = false}) {
      const row=item(id,allProfiles);
      if (row.kind !== 'update' || (row.recipient !== 'owner' && (row.profile !== profile || row.recipient !== origin()))) throw new Error('Not an update addressed to you');
      db.prepare('UPDATE mailbox_items SET read_at=COALESCE(read_at,unixepoch()) WHERE id=?').run(id);
      return {id,read:true};
    },
    incoming() {
      return db.prepare(`SELECT id FROM mailbox_items WHERE profile=? AND recipient=?
        AND ((kind='question' AND answer IS NULL) OR (kind='update' AND read_at IS NULL))
        ORDER BY id LIMIT 100`).all(profile,origin());
    },
    pending() {
      return db.prepare(`SELECT id,body,answer FROM mailbox_items WHERE profile=? AND sender=?
        AND answer IS NOT NULL AND acknowledged IS NULL ORDER BY id LIMIT 100`).all(profile,origin());
    },
    ack({id}) {
      const result=db.prepare(`UPDATE mailbox_items SET acknowledged=COALESCE(acknowledged,unixepoch())
        WHERE id=? AND profile=? AND sender=? AND answer IS NOT NULL`).run(id,profile,origin());
      if (!result.changes) throw new Error('No answer for this session');
      return {id,acknowledged:true};
    },
    count() {
      return db.prepare(`SELECT COUNT(DISTINCT sender) AS blockers FROM mailbox_items
        WHERE profile=? AND recipient='owner' AND kind='question' AND answer IS NULL`).get(profile).blockers;
    },
    destination({id,allProfiles = false}) {
      const row=item(id,allProfiles);
      const dest=db.prepare('SELECT * FROM mailbox_sessions WHERE profile=? AND session=?').get(row.profile,row.sender);
      if (!dest?.pane) throw new Error('Originating session has no registered pane');
      return dest;
    }
  };
}
