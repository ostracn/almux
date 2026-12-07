export function identityOf(db, session) {
  db.exec('CREATE TABLE IF NOT EXISTS session_identities (session TEXT PRIMARY KEY, profile TEXT NOT NULL, identity TEXT NOT NULL)');
  const row = db.prepare('SELECT identity FROM session_identities WHERE session=?').get(session || '');
  return row ? JSON.parse(row.identity) : null;
}

export function recordIdentity(db, {profile, session, role, env, project, configHome}) {
  const parent = env.ALMUX_PARENT_SESSION || null;
  const linked = parent || env.ALMUX_LEAD_SESSION || null;
  const from = linked ? identityOf(db, linked) : identityOf(db, session);
  const attempt = /^[1-9]\d{0,8}$/.test(env.ALMUX_ATTEMPT || '') ? Number(env.ALMUX_ATTEMPT) : null;
  const identity = {
    role, session, parent, lead: linked ? from?.lead || linked : session,
    feature: (linked && from?.feature) || env.ALMUX_FEATURE || from?.feature || null,
    attempt: (linked && from?.attempt) || attempt || from?.attempt || 1,
    profile, project, config_home: configHome
  };
  db.prepare('INSERT OR REPLACE INTO session_identities(session,profile,identity) VALUES(?,?,?)').run(session, profile, JSON.stringify(identity));
  return identity;
}
