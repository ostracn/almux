import {readFileSync} from 'node:fs';
import {homedir} from 'node:os';
import {join,resolve} from 'node:path';
import {openMailbox} from '../store.mjs';
import {observe} from '../outcomes.mjs';

const env=process.env;
if(env.ALMUX_SESSION_ID) {
  const event=JSON.parse(readFileSync(0,'utf8'));
  if(event.hook_event_name==='PostToolUseFailure' && event.session_id===env.ALMUX_SESSION_ID &&
     !event.is_interrupt && typeof event.tool_use_id==='string' && typeof event.tool_name==='string') {
    const db=openMailbox(env.ALMUX_HOME || join(homedir(),'.almux'));
    try {
      const exit=/^Exit code (\d+)/.exec(event.error || '');
      observe(db,{session:event.session_id,role:env.ALMUX_ROLE || 'generic',
        profile:env.ALMUX_PROFILE || resolve(env.CLAUDE_CONFIG_DIR || join(homedir(),'.claude'))},
        'tool-failure',event.tool_use_id,{tool:event.tool_name,toolUseId:event.tool_use_id,exitCode:exit?Number(exit[1]):null});
    } finally {db.close();}
  }
}
