import { readFileSync } from 'node:fs';

const gitOk=new Set(['log','show','diff','status','rev-parse','rev-list','ls-files','ls-tree','cat-file','blame','merge-base','describe','grep','shortlog','name-rev','for-each-ref','diff-tree','show-ref','add','commit']);
const branchOk=new Set(['-a','-r','-v','-vv','--list','--show-current']);
const keywords=new Set(['if','then','else','elif','do','while','until','{','}','!']);
const branchValue=new Set(['--contains','--no-contains','--merged','--no-merged']);
const gitFlagOk=new Set(['--no-pager','-P']);
const gitBadOption=/^(--output|--ext-diff|--textconv|-O|--open-files-in-pager|--upload-pack|--exec|--receive-pack)/;
const envBad=/^GIT_/i;
const ghOk=new Set(['pr view','pr diff','pr checks','pr list','pr status','run list','run view','run watch','issue view','issue list','repo view','release list','release view','auth status']);
const gitValue=new Set(['-C','--git-dir','--work-tree','--namespace','--attr-source']);
const ghValue=new Set(['-R','--repo','--hostname']);
const wrappers=new Set(['rtk','env','command','sudo','exec','nice','time','nohup','timeout']);
const wrapperValue={env:new Set(['-u','-C','--unset','--chdir']),timeout:new Set(['-s','-k','--signal','--kill-after']),nice:new Set(['-n','--adjustment']),sudo:new Set(['-u','-g','-h','-p','-C','-D','-R','-T','-U'])};
const refused=new Set(['sh','bash','zsh','dash','ksh','fish','csh','tcsh','pwsh','powershell','cmd','eval','source','.','xargs','export','declare','typeset','set','readonly','local']);
const unreadable=/\$\(|`|<<|<\(|>\(/;
const quotedHeredoc=/(?<!<)<<(-?)[ \t]*(['"])(\w+)\2([^\n]*)\n[\s\S]*?\n\t*\3(?=\n|$)/g;

function words(text) {
  const out=[];
  let word='',open=null,any=false;
  for(const ch of text) {
    if(open){if(ch===open)open=null;else word+=ch;}
    else if(ch==='"'||ch==="'"){open=ch;any=true;}
    else if(/\s/.test(ch)||';|&()`'.includes(ch)){if(word||any)out.push(word);word='';any=false;if(ch!==' '&&ch!=='\t')out.push(null);}
    else word+=ch;
  }
  if(word||any)out.push(word);
  return out;
}

function gitDenied(rest) {
  let i=0;
  while(i<rest.length&&rest[i].startsWith('-')){
    const o=rest[i].split('=')[0];
    if(gitValue.has(o))i+=rest[i].includes('=')?1:2;
    else if(gitFlagOk.has(rest[i]))i++;
    else return true;
  }
  const sub=rest[i];
  const args=rest.slice(i+1);
  if(!gitOk.has(sub)&&!['branch','remote','config','worktree'].includes(sub))return true;
  if(args.some(a=>gitBadOption.test(a)))return true;
  if(sub==='branch'){
    const listing=args.includes('--list');
    for(let k=0;k<args.length;k++){
      const o=args[k].split('=')[0];
      if(branchValue.has(o)){
        if(args[k].includes('='))continue;
        if(k+1>=args.length||args[k+1].startsWith('-'))return true;
        k++;
      }else if(!branchOk.has(args[k])&&!(listing&&!args[k].startsWith('-')))return true;
    }
    return false;
  }
  if(sub==='remote')return !(args[0]==='-v'||args[0]==='show');
  if(sub==='config')return args[0]!=='--get';
  if(sub==='worktree'){
    const flags=args.slice(1).filter(a=>a.startsWith('-'));
    return !(args[0]==='list'||(['add','remove','prune'].includes(args[0])&&(!flags.length||(args[0]==='remove'&&flags.every(a=>a==='--force')))));
  }
  return false;
}

function ghDenied(rest) {
  const verbs=[];
  for(let i=0;i<rest.length&&verbs.length<2;i++){
    const w=rest[i];
    if(w.startsWith('-')){
      if(!ghValue.has(w.split('=')[0]))return true;
      if(!w.includes('='))i++;
      continue;
    }
    verbs.push(w);
  }
  return !ghOk.has(verbs.join(' '));
}

function unsafe(command) {
  let q=null,plain='';
  for(let k=0;k<command.length;k++){
    const c=command[k],n=command[k+1]||'';
    if(q==="'"){if(c==="'")q=null;continue;}
    if(c==='$'&&/[A-Za-z_{'"]/.test(n))return true;
    if(q==='"'){if(c==='"')q=null;continue;}
    if(c==='\\'&&/[A-Za-z]/.test(n))return true;
    if(c==="'"||c==='"'){q=c;plain+='x';continue;}
    plain+=c;
  }
  return /\{[^}]*,[^}]*\}/.test(plain);
}

function denied(command) {
  command=command.replace(quotedHeredoc,(m,d,q,tag,tail)=>tail);
  if(unreadable.test(command)||unsafe(command))return true;
  const segments=[[]];
  for(const w of words(command)){if(w===null)segments.push([]);else segments.at(-1).push(w);}
  return segments.some(seg=>{
    let i=0;
    while(i<seg.length){
      const name=base(seg[i]);
      if(/^[A-Za-z_]\w*\+?=/.test(seg[i])){if(envBad.test(seg[i]))return true;i++;continue;}
      if(keywords.has(seg[i])){i++;continue;}
      if(!wrappers.has(name))break;
      i++;
      if(name==='rtk'&&['bypass','proxy'].includes(seg[i]))i++;
      if(name==='env'&&seg.slice(i).some(w=>/^-[^-]*S/.test(w)||w.startsWith('--split-string')))return true;
      while(i<seg.length&&seg[i].startsWith('-'))i+=wrapperValue[name]?.has(seg[i])?2:1;
      if(name==='timeout')i++;
    }
    if(i>=seg.length)return false;
    const prog=base(seg[i]);
    const rest=seg.slice(i+1);
    if(refused.has(prog))return true;
    if(prog==='git')return gitDenied(rest);
    if(prog==='gh')return ghDenied(rest);
    return false;
  });
}

function base(word) {
  return word.replace(/\\/g,'/').split('/').pop().replace(/\.exe$/i,'').toLowerCase();
}

let input;
try{input=JSON.parse(readFileSync(0,'utf8'));}catch{process.exit(0);}
const command=input?.tool_input?.command;
if(input?.tool_name==='Bash'&&typeof command==='string'&&denied(command)){
  process.stderr.write('The inspector reads and runs checks only: it runs read-only git and gh commands and refuses anything it cannot read.\n');
  process.exit(2);
}
