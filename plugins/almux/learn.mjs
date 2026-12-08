import { roleCatalog } from './catalog.mjs';

const usage='usage: almux learn list | show <id> | approve <id> | reject <id> | rollback <role> <revision>';

export const OWNER_COMMANDS=['learn','adopt','unadopt','assign','role new','admin-mcp'];

export function ownerDeny() {
  return OWNER_COMMANDS.flatMap(c=>['Bash(almux '+c+':*)','Bash(almux mailbox '+c+':*)']);
}

export function learnCli(db,ctx,args) {
  const [sub,first,second]=args;
  const number=(value,min)=>{
    const n=Number(value);
    if(!/^\d+$/.test(value||'') || !Number.isSafeInteger(n) || n<min)throw new Error(usage);
    return n;
  };
  roleCatalog(db,{...ctx,role:'generic'});
  const find=id=>{
    const row=db.prepare('SELECT * FROM role_proposals WHERE id=? AND profile=?').get(id,ctx.profile);
    if(!row)throw new Error('No proposal '+id+' in profile '+ctx.profile);
    return row;
  };
  if(sub==='list')return db.prepare("SELECT id,role,base,reason,review,created FROM role_proposals WHERE profile=? AND state='pending' ORDER BY id")
    .all(ctx.profile).map(row=>({...row,review:JSON.parse(row.review)}));
  if(sub==='show') {
    const row=find(number(first,1));
    return {...row,files:JSON.parse(row.files),review:JSON.parse(row.review),outcomes:JSON.parse(row.outcomes)};
  }
  if(sub==='approve' || sub==='reject') {
    const proposal=number(first,1);
    return roleCatalog(db,{...ctx,role:find(proposal).role}).approve({proposal,reject:sub==='reject'});
  }
  if(sub==='rollback' && first) {
    const target=number(second,0);
    const catalog=roleCatalog(db,{...ctx,role:first});
    const base=catalog.catalog_inspect().active;
    const {proposal}=catalog.catalog_rollback({base,target,reason:'Owner rollback to revision '+target});
    return catalog.approve({proposal});
  }
  throw new Error(usage);
}
