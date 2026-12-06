def recently_used(store, kind, project, convos=30, agent_type=None):
    db, profile, role = store
    params = (profile, role, project, agent_type or "", kind)
    rows = db.execute("""
        WITH recent AS (
          SELECT lane FROM startup_usage WHERE profile=? AND role=? AND project=? AND agent=? AND kind=?
          GROUP BY lane ORDER BY MAX(updated) DESC, lane LIMIT ?
        )
        SELECT name,count(*) FROM startup_usage WHERE profile=? AND role=? AND project=? AND agent=? AND kind=?
          AND lane IN (SELECT lane FROM recent) GROUP BY name
    """, (*params, convos, *params))
    return dict(rows)
