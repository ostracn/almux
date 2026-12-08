import { roleCatalog } from './catalog.mjs';

const usage='usage: almux learn list | show <id> | approve <id> | reject <id> | rollback <role> <revision> [--profile <name>]';

export const OWNER_COMMANDS=['learn','adopt','unadopt','assign','role new','admin-mcp'];

// Rule syntax: https://code.claude.com/docs/en/permissions (Bash and PowerShell rules). A * matches any
// text anywhere in the pattern, a trailing " *" matches the bare command only when it is the sole *,
// :* is an equivalent trailing form, compound commands are split, and deny rules match past any
// leading VAR=value. Both forms are listed so a launcher path with its own * still matches a bare command.
export function ownerDeny() {
  const launchers=['almux','almux.exe','*/almux','*/almux.exe','*\\almux','*\\almux.exe','*almux"','*almux.exe"',"*almux'","*almux.exe'"];
  const scripts=['*mailbox.mjs ','*mailbox.mjs" ',"*mailbox.mjs' ",'cargo run *almux* -- ','cargo run *almux* -- mailbox '];
  return ['Bash','PowerShell'].flatMap(tool=>OWNER_COMMANDS.flatMap(c=>
    [...launchers.flatMap(l=>[l+' '+c,l+' mailbox '+c]),...scripts.map(p=>p+c)].flatMap(p=>[tool+'('+p+')',tool+'('+p+' *)'])));
}

export function learnCli(db,ctx,args) {
  const at=args.indexOf('--profile');
  const chosen=at<0?undefined:args[at+1];
  if(at>=0 && !chosen)throw new Error(usage);
  const [sub,first,second]=at<0?args:[...args.slice(0,at),...args.slice(at+2)];
  const number=(value,min)=>{
    const n=Number(value);
    if(!/^\d+$/.test(value||'') || !Number.isSafeInteger(n) || n<min)throw new Error(usage);
    return n;
  };
  roleCatalog(db,{...ctx,role:'generic'});
  const find=id=>{
    const row=db.prepare('SELECT * FROM role_proposals WHERE id=?').get(id);
    if(!row)throw new Error('No proposal '+id);
    return row;
  };
  if(sub==='list')return db.prepare("SELECT id,profile,role,base,reason,review,created FROM role_proposals WHERE state='pending' ORDER BY id")
    .all().map(row=>({...row,review:JSON.parse(row.review)}));
  if(sub==='show') {
    const row=find(number(first,1));
    return {...row,files:JSON.parse(row.files),review:JSON.parse(row.review),outcomes:JSON.parse(row.outcomes)};
  }
  if(sub==='approve' || sub==='reject') {
    const proposal=number(first,1);
    const row=find(proposal);
    return roleCatalog(db,{...ctx,profile:row.profile,role:row.role}).approve({proposal,reject:sub==='reject'});
  }
  if(sub==='rollback' && first) {
    const target=number(second,0);
    const profiles=db.prepare('SELECT DISTINCT profile FROM role_revisions WHERE role=? ORDER BY profile').all(first).map(r=>r.profile);
    if(!chosen && profiles.length!==1)throw new Error('Name the profile with --profile; role '+first+' has revisions in: '+(profiles.join(', ')||'none'));
    if(chosen && !profiles.includes(chosen))throw new Error('Unknown profile '+chosen+' for role '+first+'; it has revisions in: '+(profiles.join(', ')||'none'));
    const catalog=roleCatalog(db,{...ctx,profile:chosen||profiles[0],role:first});
    const base=catalog.catalog_inspect().active;
    const {proposal}=catalog.catalog_rollback({base,target,reason:'Owner rollback to revision '+target});
    return catalog.approve({proposal});
  }
  throw new Error(usage);
}
