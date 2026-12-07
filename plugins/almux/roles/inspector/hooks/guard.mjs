import { readFileSync } from 'node:fs';

const gitOk=new Set(['log','show','diff','status','rev-parse','rev-list','ls-files','ls-tree','cat-file','blame','merge-base','describe','grep','shortlog','name-rev','for-each-ref','diff-tree','show-ref','add','commit']);
const branchOk=new Set(['-a','-r','-v','-vv','--list','--show-current']);
const keywords=new Set(['function','coproc','if','then','else','elif','do','while','until','{','}','!']);
const branchValue=new Set(['--contains','--no-contains','--merged','--no-merged']);
const gitFlagOk=new Set(['--no-pager','-P']);
const gitBadOption=/^(--output|--ext-diff|--textconv|-O|--open-files-in-pager|--upload-pack|--exec|--receive-pack)/;
const envBad=/^GIT_/i;
const ghOk=new Set(['pr view','pr diff','pr checks','pr list','pr status','run list','run view','run watch','issue view','issue list','repo view','release list','release view','auth status']);
const gitValue=new Set(['-C','--git-dir','--work-tree','--namespace','--attr-source']);
const ghValue=new Set(['-R','--repo','--hostname']);
const wrappers=new Set(['rtk','env','command','sudo','exec','nice','time','nohup','timeout']);
const wrapperValue={env:new Set(['-u','-C','--unset','--chdir']),timeout:new Set(['-s','-k','--signal','--kill-after']),nice:new Set(['-n','--adjustment']),sudo:new Set(['-u','-g','-h','-p','-C','-D','-R','-T','-U'])};
const refused=new Set(['alias','unalias','builtin','sh','bash','zsh','dash','ksh','fish','csh','tcsh','pwsh','powershell','cmd','eval','source','.','xargs','export','declare','typeset','set','readonly','local']);
const unreadable=/\$\(|`|<<|<\(|>\(/;
const hole='\x01';
const commitHead=/"\$\(cat[ \t]*<<(-?)'(\w+)'\n/y;
const heredocMark=/<<(-?)[ \t]*(['"])(\w+)\2(?![\w'"\\$])/y;
const msgFlag=/^(?:-[A-Za-z]*m|--message)$/;
const redirect=/^(?:\d*|&)(?:>>|>\||>&|<&|<>|>|<)(.*)$/;

function heredocEnd(text,pos,dash,tag) {
  for(;;){
    let end=text.indexOf('\n',pos);
    if(end<0)end=text.length;
    const line=text.slice(pos,end);
    if((dash?line.replace(/^\t+/,''):line)===tag)return end;
    if(end>=text.length)return -1;
    pos=end+1;
  }
}

function strip(text) {
  let out='',q=null,pending=[];
  for(let k=0;k<text.length;k++){
    const c=text[k];
    if(q==="'"){out+=c;if(c==="'")q=null;continue;}
    if(c==='\\'&&k+1<text.length&&q!=="'"){
      if(text[k+1]==='\n'){k++;continue;}
      out+=c+text[++k];
      continue;
    }
    if(q==='"'){out+=c;if(c==='"')q=null;continue;}
    if(c==="'"){q=c;out+=c;continue;}
    if(c==='"'){
      commitHead.lastIndex=k;
      const m=commitHead.exec(text);
      if(m){
        const end=heredocEnd(text,k+m[0].length,m[1],m[2]);
        if(end>=0&&text.startsWith('\n)"',end)){out+='"'+hole+'"';k=end+2;continue;}
      }
      q=c;out+=c;continue;
    }
    if(c==='#'){
      if(/[<>]/.test(text[k-1]??''))return null;
      if(k===0||/[\s;|&(]/.test(text[k-1])){while(k+1<text.length&&text[k+1]!=='\n')k++;continue;}
    }
    if(c==='<'&&text[k-1]!=='<'&&text.startsWith('<<',k)&&text[k+2]!=='<'){
      heredocMark.lastIndex=k;
      const m=heredocMark.exec(text);
      if(m){pending.push({dash:m[1],tag:m[3]});k+=m[0].length-1;continue;}
    }
    if(c==='\n'&&pending.length){
      let pos=k+1;
      for(const p of pending){
        const end=heredocEnd(text,pos,p.dash,p.tag);
        if(end<0)return null;
        pos=end+1;
      }
      out+=c;k=pos-2;pending=[];
      continue;
    }
    out+=c;
  }
  return q||pending.length?null:out;
}

function words(text) {
  const out=[];
  let word='',open=null,any=false;
  for(let k=0;k<text.length;k++){
    const ch=text[k],n=text[k+1];
    if(open==="'"){if(ch==="'")open=null;else word+=ch;}
    else if(ch==='\\'&&n!==undefined&&(!open||'"\\$`'.includes(n))){word+=n;any=true;k++;}
    else if(open){if(ch===open)open=null;else word+=ch;}
    else if(ch==='"'||ch==="'"){open=ch;any=true;}
    else if(ch==='&'&&(/[<>]/.test(text[k-1]??'')||n==='>'))word+=ch;
    else if(/\s/.test(ch)||';|&()`'.includes(ch)){if(word||any)out.push(word);word='';any=false;if(ch!==' '&&ch!=='\t')out.push(null);}
    else word+=ch;
  }
  if(word||any)out.push(word);
  return out;
}

function gitDenied(rest) {
  if(rest.length===1&&(rest[0]==='--version'||rest[0]==='version'))return false;
  let i=0;
  while(i<rest.length&&rest[i].startsWith('-')){
    const o=rest[i].split('=')[0];
    if(gitValue.has(o))i+=rest[i].includes('=')?1:2;
    else if(gitFlagOk.has(rest[i]))i++;
    else return `git option ${rest[i]} is not allowed; allowed: ${[...gitFlagOk,...gitValue].join(', ')}`;
  }
  const sub=rest[i];
  const args=rest.slice(i+1);
  if(!gitOk.has(sub)&&!['branch','remote','config','worktree'].includes(sub))return `git ${sub} is not allowed; allowed: ${[...gitOk,'branch','remote','config','worktree'].join(', ')}`;
  for(let k=0;k<rest.length;k++){
    if(!rest[k].includes(hole))continue;
    const ok=k>i&&sub==='commit'&&(msgFlag.test(rest[k-1])||rest[k]==='--message='+hole);
    if(!ok)return 'the heredoc message form is allowed only after -m of git commit';
  }
  const bad=args.find(a=>gitBadOption.test(a));
  if(bad)return `git option ${bad} is not allowed because it writes files or runs programs`;
  if(sub==='branch'){
    const listing=args.includes('--list');
    for(let k=0;k<args.length;k++){
      const o=args[k].split('=')[0];
      if(branchValue.has(o)){
        if(args[k].includes('='))continue;
        if(k+1>=args.length||args[k+1].startsWith('-'))return `git branch ${args[k]} needs a commit value`;
        k++;
      }else if(!branchOk.has(args[k])&&!(listing&&!args[k].startsWith('-')))return `git branch ${args[k]} is not allowed; allowed: ${[...branchOk].join(', ')} and --contains/--no-contains/--merged/--no-merged with a commit`;
    }
    return false;
  }
  if(sub==='remote'){
    const names=args[0]==='show'?args.slice(1).filter(a=>a!=='-n'):[];
    const readOnly=args.every(a=>a==='-v'||a==='--verbose')||(names.length===1&&!names[0].startsWith('-'));
    return readOnly?false:'git remote is allowed only as -v, --verbose or show <name>';
  }
  if(sub==='config')return args[0]==='--get'?false:'git config is allowed only as --get';
  if(sub==='worktree'){
    const verb=args[0];
    const allowed={add:['--detach'],remove:['--force','-f'],prune:[],list:null}[verb];
    if(allowed===undefined)return `git worktree ${verb} is not allowed; allowed: add, remove, prune, list`;
    if(allowed===null)return false;
    const flag=args.slice(1).find(a=>a.startsWith('-')&&!allowed.includes(a));
    if(flag)return `git worktree ${verb} flag ${flag} is not allowed; allowed: ${allowed.join(', ')||'no flags'}`;
  }
  return false;
}

function ghDenied(rest) {
  const verbs=[];
  for(let i=0;i<rest.length&&verbs.length<2;i++){
    const w=rest[i];
    if(w.startsWith('-')){
      if(!ghValue.has(w.split('=')[0]))return `gh option ${w} is not allowed; allowed: ${[...ghValue].join(', ')}`;
      if(!w.includes('='))i++;
      continue;
    }
    verbs.push(w);
  }
  return ghOk.has(verbs.join(' '))?false:`gh ${verbs.join(' ')} is not allowed; allowed: ${[...ghOk].join(', ')}`;
}

function unsafe(command) {
  let q=null,plain='';
  for(let k=0;k<command.length;k++){
    const c=command[k],n=command[k+1]||'';
    if(q==="'"){if(c==="'")q=null;continue;}
    if(c==='$'&&/[A-Za-z_{'"]/.test(n))return 'variable or $-quote expansion';
    if(q==='"'){if(c==='\\')k++;else if(c==='"')q=null;continue;}
    if(c==='\\'){
      if(/[A-Za-z]/.test(n))return 'backslash escape before a letter';
      k++;plain+='x';continue;
    }
    if(c==="'"||c==='"'){q=c;plain+='x';continue;}
    plain+=c;
  }
  return /\{[^}]*,[^}]*\}/.test(plain)?'brace expansion':false;
}

function denied(command) {
  if(command.includes(hole))return 'unreadable control character';
  const text=strip(command);
  if(text===null)return 'a heredoc, quote or comment the guard cannot read';
  command=text;
  if(unreadable.test(command))return 'command substitution, backtick, unquoted heredoc or process substitution cannot be read; allowed only as git commit -m "$(cat <<\'EOF\' ... EOF)"';
  const odd=unsafe(command);
  if(odd)return odd;
  const segments=[[]];
  for(const w of words(command)){if(w===null)segments.push([]);else segments.at(-1).push(w);}
  for(const seg of segments){
    const why=segmentDenied(seg);
    if(why)return why;
  }
  return false;
}

function segmentDenied(seg) {
    let i=0;
    while(i<seg.length){
      const skip=redirect.exec(seg[i]);
      if(skip){i+=skip[1]?1:2;continue;}
      const name=base(seg[i]);
      if(name==='command'&&['-v','-V'].includes(seg[i+1]))return false;
      if(/^[A-Za-z_]\w*\+?=/.test(seg[i])){if(envBad.test(seg[i]))return true;i++;continue;}
      if(seg[i]==='function'||seg[i]==='coproc')return `${seg[i]} definitions are not allowed`;
      if(keywords.has(seg[i])){i++;continue;}
      if(!wrappers.has(name))break;
      i++;
      if(name==='rtk'&&['bypass','proxy'].includes(seg[i]))i++;
      if(name==='env'&&seg.slice(i).some(w=>/^-[^-]*S/.test(w)||w.startsWith('--split-string')))return 'env -S is not allowed';
      while(i<seg.length&&seg[i].startsWith('-'))i+=wrapperValue[name]?.has(seg[i])?2:1;
      if(name==='timeout')i++;
    }
    if(i>=seg.length)return false;
    const prog=base(seg[i]);
    const rest=seg.slice(i+1);
    if(seg.some(w=>w.includes(hole))&&(prog!=='git'||seg.slice(0,i+1).some(w=>w.includes(hole))))return 'the heredoc message form is allowed only after -m of git commit';
    if(refused.has(prog))return `${prog} is not allowed: shells, eval, source, aliases and xargs run code the guard cannot read`;
    if(prog==='git')return gitDenied(rest);
    if(prog==='gh')return ghDenied(rest);
    return false;
}

function base(word) {
  return word.replace(/\\/g,'/').split('/').pop().replace(/\.exe$/i,'').toLowerCase();
}

let input;
try{input=JSON.parse(readFileSync(0,'utf8'));}catch{process.exit(0);}
const command=input?.tool_input?.command;
const why=input?.tool_name==='Bash'&&typeof command==='string'&&denied(command);
if(why){
  process.stderr.write(`refused: ${why}. The inspector reads and runs checks only: it runs read-only git and gh commands and refuses anything it cannot read.\n`);
  process.exit(2);
}
