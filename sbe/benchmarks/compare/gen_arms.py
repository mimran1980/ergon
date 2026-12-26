#!/usr/bin/env python3
"""Writes what every arm of this comparison shares, into generated/: the schemas, cut from the repository's fixtures to the
messages compared; the test frames with their checksums, computed here and by no codec; and one statement per field for the
hand-written, zerocopy, sbe-tool C++ and Java arms. The schema is the only input, so all arms read and write the same fields."""
import pathlib
import re
import struct
import sys
import xml.etree.ElementTree as ET

SZ={'char':1,'int8':1,'uint8':1,'int16':2,'uint16':2,'int32':4,'uint32':4,'int64':8,'uint64':8}
RS={'char':'u8','int8':'i8','uint8':'u8','int16':'i16','uint16':'u16','int32':'i32','uint32':'u32','int64':'i64','uint64':'u64'}
def loc(e): return e.tag.split('}')[-1]
def snake(n):
    n=re.sub(r'(.)([A-Z][a-z]+)',r'\1_\2',n); return re.sub(r'([a-z0-9])([A-Z])',r'\1_\2',n).lower()
class Schema:
    def __init__(s,p):
        s.root=ET.parse(p).getroot(); s.t={}
        for ts in s.root:
            if loc(ts)=='types':
                for t in ts: s.t[t.get('name')]=t
    def field(s,f):
        """(name, kind, prim, size, optional null or None, since)"""
        ty=f.get('type'); pres=f.get('presence'); since=int(f.get('sinceVersion') or 0)
        if ty in SZ: return (f.get('name'),'prim',ty,SZ[ty],pres=='optional',None,since)
        t=s.t[ty]; k=loc(t); pres=pres or t.get('presence')
        if k=='type':
            if pres=='constant': return (f.get('name'),'const',None,0,False,None,since)
            p=t.get('primitiveType'); n=int(t.get('length') or 1)
            if n>1: return (f.get('name'),'array',p,SZ[p]*n,False,None,since)
            return (f.get('name'),'prim',p,SZ[p],pres=='optional',t.get('nullValue'),since)
        if k in('enum','set'):
            e=t.get('encodingType'); p=e if e in SZ else s.t[e].get('primitiveType')
            return (f.get('name'),k,p,SZ[p],pres=='optional',None,since)
        if k=='composite':
            m=[x for x in t if x.get('presence')!='constant']; assert len(m)==1,ty
            p=m[0].get('primitiveType'); return (f.get('name'),'comp',p,SZ[p],m[0].get('presence')=='optional',m[0].get('nullValue'),since)
    def owner(s,e):
        out=[];at=0
        for f in e:
            if loc(f)=='field':
                r=s.field(f)
                if f.get('offset'): at=int(f.get('offset'))
                if r[1]!='const': out.append(r+(at,))
                at+=r[3]
        return out,int(e.get('blockLength') or at),[g for g in e if loc(g)=='group'],[d for d in e if loc(d)=='data']
    def msg(s,n): return next(m for m in s.root if m.get('name')==n)

def cut(source, name, messages):
    text = pathlib.Path('../..', source).read_text()
    head = text[:re.search(r'<(\w+:)?message name', text).start()]
    body = [re.search(rf'<(\w+:)?message name="{m}".*?</(\w+:)?message>', text, re.S).group(0) for m in messages]
    head = re.sub(r'package="[^"]*"', f'package="{name}"', head, count=1)
    end = re.search(r'</(\w+:)?messageSchema>', text).group(0)
    pathlib.Path(f'generated/schemas/{name}.xml').write_text(head + '\n'.join([*body, end]) + '\n')


pathlib.Path('generated/schemas').mkdir(parents=True, exist_ok=True)
FIXTURES = 'tests/fixtures/schemas/'
cut(FIXTURES + 'binance_spot_3_5.xml', 'spot', ['DepthResponse', 'TradesResponse', 'ExecutionReportEvent'])
cut(FIXTURES + 'cme_templates_FixBinary.xml', 'fut', ['MDIncrementalRefreshBook46'])
cut(FIXTURES + 'ilinkbinary.xml', 'ord', ['NewOrderSingle514'])
cut('benchmarks/schemas/trades.xml', 'fills', ['Trades'])
if sys.argv[1:] == ['schemas']:   # sbe-tool reads these; the statements below name its output's types
    sys.exit()
FMT={'char':'B','int8':'b','uint8':'B','int16':'h','uint16':'H','int32':'i','uint32':'I','int64':'q','uint64':'Q'}
NULL={'int64':-2**63,'int32':-2**31,'uint64':2**64-1,'uint32':2**32-1,'uint16':65535,'uint8':255,'int8':-128}
M=2**64-1
def lim(p): 
    n={'q':63,'Q':63,'i':31,'I':32,'h':15,'H':16,'b':7,'B':7}[FMT[p]]; return 2**n
spot,fut,ordr=(Schema(f'generated/schemas/{x}.xml') for x in('spot','fut','ord'))
EN={'orderType':1,'side':1,'timeInForce':0,'executionType':4,'orderStatus':1,'isWorking':1,'isMaker':1,'isBestMatch':1,'matchType':1,
    'selfTradePreventionMode':2,'orderCapacity':1,'workingFloor':1,'usedSor':0,'pegPriceType':255,'pegOffsetType':255,'expiryReason':255,
    'Side':1,'OrdType':ord('2'),'TimeInForce':0,'ManualOrderIndicator':1,'ExecInst':1,'ExecutionMode':ord('A'),'LiquidityFlag':1,'ManagedOrder':0,'ShortSaleType':0}
SMALL={'priceExponent':-8,'qtyExponent':-8,'commissionExponent':-8}
def value(f,i,absent):
    n,k,p,sz,opt,nul,since,at=f
    if n in EN: return EN[n]
    if n in SMALL: return SMALL[n]
    if k=='array': return bytes((ord('A')+(i+j)%26) for j in range(sz))
    if opt and absent: return int(nul) if nul else NULL[p]
    return (1_700_000_000_123_456+i*7_919*(i+3))%lim(p)
def nullof(f): return int(f[5]) if f[5] else NULL[f[2]]
def block(fs,b,seed,absent_every):
    buf=bytearray(b); s=0
    for i,f in enumerate(fs):
        v=value(f,i+seed,absent_every and i%absent_every==0)
        if f[1]=='array': buf[f[7]:f[7]+f[3]]=v; s+=v[0]+v[-1]; continue
        struct.pack_into('<'+FMT[f[2]],buf,f[7],v)
        if not(f[4] and f[1]!='enum' and v==nullof(f)): s+=v
    return bytes(buf),s
def data(b): return struct.pack('B',len(b))+b
def mix(a,b): return a+len(b)+(b[0] if b else 0)
out=[]; cpp=[]
def const(n,frame,s):
    out.append(f'pub static {n}: [u8; {len(frame)}] = {list(frame)};\npub const {n}_SUM: u64 = {s&M};')
    cpp.append(f'static const unsigned char {n}[] = {{{",".join(map(str,frame))}}};\nstatic const std::uint64_t {n}_SUM = {s&M}ull;')
# execution report
fs,eb,_,_=spot.owner(spot.msg('ExecutionReportEvent')); b,s=block(fs,eb,0,2)
texts=[b'BTCUSDT',b'x-ab12cd34ef56gh78',b'',b'BNB',b'',b'']
tail=b''.join(map(data,texts)); 
for t in texts: s=mix(s,t)
EXEC=struct.pack('<4H',eb,603,3,5)+b+tail; const('EXEC',EXEC,s)
# order
of,ob,_,_=ordr.owner(ordr.msg('NewOrderSingle514')); b,s=block(of,ob,5,3)
o=ordr.root; ORDER=struct.pack('<4H',ob,514,int(o.get('id')),int(o.get('version')))+b; const('ORDER',ORDER,s)
# depth 20+20
def lv(i,side): return (6_500_000_000_000+(-i if side==0 else i+1)*1_000_000, 12_345_678+i*7_919)
s=99_887_766-16; body=struct.pack('<qbb',99_887_766,-8,-8)
for side in(0,1):
    body+=struct.pack('<HI',16,20)
    for i in range(20): p,q=lv(i,side); body+=struct.pack('<qq',p,q); s+=p+q
const('DEPTH',struct.pack('<4H',10,200,3,5)+body,s)
# trades 10
s=-16; body=struct.pack('<bb',-8,-8)+struct.pack('<HI',42,10)
for i in range(10):
    r=(4_000_000_000+i,6_500_000_000_000+i*10,1000+i,777_000+i,1_700_000_000_000_000+i,i%2,1); body+=struct.pack('<5qBB',*r); s+=sum(r)
const('TRADES',struct.pack('<4H',2,201,3,5)+body,s)
# futures book 4+4
r=fut.msg('MDIncrementalRefreshBook46'); mf,mb,gs,_=fut.owner(r); g0,b0,_,_=fut.owner(gs[0]); g1,b1,_,_=fut.owner(gs[1])
s=0; body=struct.pack('<QB',1_700_000_000_000_000_000,128).ljust(11,b'\0'); s+=1_700_000_000_000_000_000+128
body+=struct.pack('<HB',b0,4)
for i in range(4):
    v=(4_500_250_000_000+i*250_000_000,10+i,7_654,1_000+i,3+i,1+i,[1,0,2,1][i],[ord('0'),ord('1'),ord('0'),ord('E')][i],2**31-1)
    e=struct.pack('<qiiIiBBBi',*v).ljust(b0,b'\0'); body+=e; s+=sum(v[:8])
body+=struct.pack('<HxxxxxB',b1,4)
for i in range(4):
    v=(888_000+i,777_000+i,5+i,i+1,[1,0,2,1][i]); body+=struct.pack('<QQiBB',*v).ljust(b1,b'\0'); s+=sum(v)
f=fut.root; const('FBOOK',struct.pack('<4H',mb,46,int(f.get('id')),int(f.get('version')))+body,s)

# ---- Rust statements
def hand_read(f,b='b'):
    n,k,p,sz,opt,nul,since,at=f; t=RS[p]
    if k=='array': return f'({b}[{at}] as u64).wrapping_add({b}[{at+sz-1}] as u64)'
    r=f'{b}[{at}] as {t}' if sz==1 else f'{t}::from_le_bytes({b}[{at}..{at+sz}].try_into().unwrap())'
    if opt and k!='enum': return f'{{ let v = {r}; if v == {nullof(f)} {{ 0 }} else {{ v as u64 }} }}'
    return f'({r}) as u64'
def ergo_read(f):
    n,k,p,sz,opt,*_=f; n=snake(n)
    if k=='comp': return f'd.{n}().mantissa().map_or(0, |v| v as u64)'
    if k=='set': return f'd.{n}().raw() as u64'
    if k=='array': return f'{{ let a = d.{n}(); (a[0] as u64).wrapping_add(a[{sz-1}] as u64) }}'
    if opt: return f'd.{n}().map_or({255 if k=="enum" else 0}, |v| v as u64)'
    return f'd.{n}() as u64'
def tool_read(f):
    n,k,p,sz,opt,*_=f
    if k=='enum': return f'd.{snake(n)}() as u64'
    if k=='array': return ergo_read(f)
    return ergo_read(f).replace('.raw()','.0')
def zc_ty(f):
    k,p,sz=f[1],f[2],f[3]
    if k=='array': return f'[u8; {sz}]'
    return RS[p] if sz==1 else 'zle::'+RS[p].upper()
def zc_read(f):
    n,k,p,sz,opt,*_=f; r=f'z.{snake(n)}'+('' if sz==1 else '.get()')
    if k=='array': return f'(z.{snake(n)}[0] as u64).wrapping_add(z.{snake(n)}[{sz-1}] as u64)'
    if opt and k!='enum': return f'{{ let v = {r}; if v == {nullof(f)} {{ 0 }} else {{ v as u64 }} }}'
    return f'{r} as u64'
def summing(name,arg,fs,rd):
    return f'#[inline(always)] pub fn {name}({arg}) -> u64 {{ let mut acc = 0u64;\n'+''.join(f'    acc = acc.wrapping_add({rd(f)});\n' for f in fs)+'    acc }'
out.append(summing('exec_hand',f'b: &[u8; {eb}]',fs,hand_read))
out.append(summing('exec_ergo','d: &crate::spot_ergo::ExecutionReportEventDecoder<\'_>',fs,ergo_read))
out.append(summing('exec_tool','d: &spot::execution_report_event_codec::decoder::ExecutionReportEventDecoder<\'_>',fs,tool_read))
def zstruct(n,fs,b):
    used=max(f[7]+f[3] for f in fs); body=''.join(f'    pub {snake(f[0])}: {zc_ty(f)},\n' for f in fs)
    at=0
    for f in fs: assert f[7]==at,(n,f); at+=f[3]
    if b>used: body+=f'    pub pad: [u8; {b-used}],\n'
    return f'#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned, Clone, Copy)]\n#[repr(C)]\npub struct {n} {{\n{body}}}'
out.append(zstruct('ExecZ',fs,eb)); out.append(summing('exec_zc','z: &ExecZ',fs,zc_read))
out.append(zstruct('OrderZ',of,ob)); out.append(zstruct('MdEntryZ',g0,b0)); out.append(zstruct('OidEntryZ',g1,b1))
out.append(summing('md_zc','z: &MdEntryZ',g0,zc_read)); out.append(summing('oid_zc','z: &OidEntryZ',g1,zc_read))
out.append(summing('md_hand',f'b: &[u8; {b0}]',g0,hand_read)); out.append(summing('oid_hand',f'b: &[u8; {b1}]',g1,hand_read))
# encode sources: ergo's own value struct, read back from the frame; the hand and zerocopy writers take the same struct
def src_ergo(f,own=False):
    n,k,p,sz,opt,*_=f; n=snake(n)
    if k=='comp': return f'{n}: d.{n}_value()'
    return f'{n}: d.{n}()'
out.append('pub fn exec_src() -> crate::spot_ergo::ExecutionReportEventFixedFields { let d = crate::spot_ergo::ExecutionReportEventDecoder::try_decode(&EXEC, 0).unwrap(); crate::spot_ergo::ExecutionReportEventFixedFields { '+', '.join(map(src_ergo,fs))+' } }')
out.append('pub fn order_src() -> crate::ord_ergo::NewOrderSingle514FixedFields { let d = crate::ord_ergo::NewOrderSingle514Decoder::try_decode(&ORDER, 0).unwrap(); crate::ord_ergo::NewOrderSingle514FixedFields { '+', '.join(map(src_ergo,of))+' } }')
def raw(f):
    n,k,p,sz,opt,*_=f; n=snake(n); t=RS[p]
    if k=='array': return f's.{n}'
    if k=='comp': return f's.{n}.0'
    if k=='enum': return f's.{n}.map_or(255u8, |v| v as u8)' if opt else f'(s.{n} as u8)'
    if k=='set': return f's.{n}.raw()'
    if opt: return f's.{n}.unwrap_or({nullof(f)}{t})'
    return f's.{n}'
def hand_write(f):
    n,k,p,sz,opt,nul,since,at=f; r=raw(f)
    if k in('array','comp'): return f'    b[{at}..{at+sz}].copy_from_slice(&{r});\n'
    if sz==1: return f'    b[{at}] = {r} as u8;\n'
    return f'    b[{at}..{at+sz}].copy_from_slice(&{r}.to_le_bytes());\n'
def zc_write(f):
    n,k,p,sz,opt,*_=f; r=raw(f)
    if k=='array': v=r
    elif k=='comp': v=f'zle::I64::from_bytes({r})'
    elif sz==1: v=f'{r} as {RS[p]}'
    else: v=f'zle::{RS[p].upper()}::new({r})'
    return f'{snake(f[0])}: {v}'
for nm,ty,fl,bl,z in(('exec','crate::spot_ergo::ExecutionReportEventFixedFields',fs,eb,'ExecZ'),('order','crate::ord_ergo::NewOrderSingle514FixedFields',of,ob,'OrderZ')):
    out.append(f'#[inline(always)] pub fn {nm}_hand_write(b: &mut [u8; {bl}], s: &{ty}) {{\n'+''.join(map(hand_write,fl))+'}')
    out.append(f'#[inline(always)] pub fn {nm}_zc_value(s: &{ty}) -> {z} {{ {z} {{ '+', '.join(map(zc_write,fl))+' } }')
    # setters one by one, for ergo and sbe-tool
def tool_field_ty(f,crate,types):
    n,k,p,sz,opt,*_=f
    if k in('enum','set'):
        return None
    if k=='array': return f'[u8; {sz}]'
    t=RS[p] if k!='comp' else 'i64'
    return f'Option<{t}>' if opt else t
def tool_src(nm,crate,schema,msgname,fl,dec,frame):
    m=schema.msg(msgname); ty={f.get('name'):f.get('type') for f in m if f.get('name')}
    def mod(t): 
        d=pathlib.Path(f'generated/tool/rust/{crate}/src'); 
        for p in d.glob('*.rs'):
            mm=re.search(r'pub (?:enum|struct) (\w+)\b',p.read_text())
            if mm and mm[1].lower()==t.lower().replace('_','') and not p.name.endswith('_codec.rs'): return f'{crate}::{p.stem}::{mm[1]}'
        raise KeyError(t)
    decl='';init='';setters=''
    for f in fl:
        n,k,p,sz,opt,nul,*_=f; s=snake(n)
        t=tool_field_ty(f,crate,None) or mod(ty[n]); decl+=f'    pub {s}: {t},\n'
        if k=='comp':
            init+=f'let {s} = {{ let v = i64::from_le_bytes({frame}[8+{f[7]}..8+{f[7]}+8].try_into().unwrap()); if v == {nullof(f)} {{ None }} else {{ Some(v) }} }};\n'
            setters+=f'    let mut p = e.{s}_encoder(); p.mantissa_opt(s.{s}); let mut e = p.parent().unwrap();\n'
        else:
            init+=f'let {s} = d.{s}();\n'
            arg=f's.{s}' if k!='array' else f'&s.{s}'
            setters+=f'    e.{s}{"_opt" if opt and k!="enum" else ""}({arg});\n'
    names=', '.join(snake(f[0]) for f in fl)
    out.append(f'#[derive(Clone)] pub struct {nm}ToolSrc {{\n{decl}}}\npub fn {nm.lower()}_tool_src() -> {nm}ToolSrc {{ let d = {dec}; {init} {nm}ToolSrc {{ {names} }} }}')
    out.append(f'macro_rules! {nm.lower()}_tool_set {{ ($e:ident, $s:ident) => {{{{ let s = $s; let mut e = $e;\n{setters} e }}}} }}\npub(crate) use {nm.lower()}_tool_set;')
tool_src('Exec','spot',spot,'ExecutionReportEvent',fs,'spot::execution_report_event_codec::decoder::ExecutionReportEventDecoder::default().wrap(spot::ReadBuf::new(&EXEC), 8, 282, 5)','EXEC')
tool_src('Order','ord',ordr,'NewOrderSingle514',of,'ord::new_order_single_514_codec::decoder::NewOrderSingle514Decoder::default().wrap(ord::ReadBuf::new(&ORDER), 8, 116, 99)','ORDER')
def ergo_set(f):
    n,k,p,sz,opt,*_=f; n=snake(n)
    return f'    e.{n}(s.{n}.clone());\n'
out.append('macro_rules! order_ergo_set { ($e:ident, $s:ident) => {{ let s = $s; let mut e = $e;\n'+''.join(map(ergo_set,of))+' e }} }\npub(crate) use order_ergo_set;')
pathlib.Path('generated/fields.rs').write_text('use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned, little_endian as zle};\n'+'\n'.join(out)+'\n')
# ---- C++ statements
def cc(n): return n[0].lower()+n[1:]
def cpp_read(f,m='m'):
    n,k,p,sz,opt,nul,*_=f; c=cc(n)
    if k=='array': return f'(std::uint64_t){m}.{c}(0) + (std::uint64_t){m}.{c}({sz-1})'
    if k=='set': return f'(std::uint64_t){m}.{c}().rawValue()'
    if k=='enum': return f'(std::uint64_t){m}.{c}()'
    if k=='comp': return f'opt({m}.{c}().mantissa(), (std::int64_t){nullof(f)}ll)'
    if opt: return f'opt({m}.{c}(), {m}.{c}NullValue())'
    return f'(std::uint64_t){m}.{c}()'
def cppsum(name,ty,fl): return f'static inline __attribute__((always_inline)) std::uint64_t {name}({ty} &m) {{ std::uint64_t a = 0;\n'+''.join(f'  a += {cpp_read(f)};\n' for f in fl)+'  return a; }'
cpp.insert(0,'#pragma once\n#include <cstdint>\ntemplate<class T> static inline std::uint64_t opt(T v, T n) { return v == n ? 0 : (std::uint64_t)v; }')
cpp.append(cppsum('exec_cpp','spot::ExecutionReportEvent',fs)); cpp.append(cppsum('md_cpp','fut::MDIncrementalRefreshBook46::NoMDEntries',g0)); cpp.append(cppsum('oid_cpp','fut::MDIncrementalRefreshBook46::NoOrderIDEntries',g1))
def cppt(p): return 'char' if p=='char' else f'std::{p}_t'
decl='';load='';sets=''
for f in of:
    n,k,p,sz,opt,nul,since,at=f; c=cc(n)
    t=f'char' if k=='array' else cppt(p)
    decl+=f'  {t} {c}{f"[{sz}]" if k=="array" else ""};\n'; load+=f'  std::memcpy({"" if k=="array" else "&"}s.{c}, ORDER + 8 + {at}, {sz});\n'
    if k=='array': sets+=f'  m.put{n}((const char *)s.{c});\n'
    elif k=='comp': sets+=f'  m.{c}().mantissa(s.{c});\n'
    elif k=='set': sets+=f'  m.{c}().rawValue(s.{c});\n'
    elif k=='enum': sets+=f'  m.{c}(static_cast<std::remove_const_t<decltype(m.{c}())>>(s.{c}));\n'
    else: sets+=f'  m.{c}(s.{c});\n'
cpp.append(f'struct OrderSrc {{\n{decl}}};\nstatic OrderSrc order_src() {{ OrderSrc s;\n{load}  return s; }}\nstatic inline __attribute__((always_inline)) void order_cpp(ord::NewOrderSingle514 &m, const OrderSrc &s) {{\n{sets}}}')
pathlib.Path('generated/fields.h').write_text('\n'.join(cpp)+'\n')
# ---- Java statements
def j_read(f,m='m'):
    n,k,p,sz,opt,nul,*_=f; c=cc(n)
    if k=='array': return f'{m}.{c}(0) + {m}.{c}({sz-1})'
    if k=='set': return f'{m}.{c}().getRaw()'
    if k=='enum': return f'{m}.{c}().value()'
    if k=='comp': return f'opt({m}.{c}().mantissa(), {nullof(f)}L)'
    if opt: return f'opt({m}.{c}(), {m}.{c}NullValue())'
    return f'{m}.{c}()'
def j_sum(name,ty,fl): return f'  static long {name}({ty} m) {{ long a = 0;\n'+''.join(f'    a += {j_read(f)};\n' for f in fl)+'    return a; }\n'
j='final class Fields {\n  static long opt(long v, long n) { return v == n ? 0 : v; }\n'
def j_arr(n,frame,s):
    s&=M; s=s-2**64 if s>=2**63 else s
    return f'  static final byte[] {n} = {{{",".join(str(b-256 if b>127 else b) for b in frame)}}};\n  static final long {n}_SUM = {s}L;\n'
for line in out:
    m=re.match(r'pub static (\w+): \[u8; \d+\] = \[(.*)\];\npub const \w+: u64 = (\d+);',line)
    if m: j+=j_arr(m[1],[int(x) for x in m[2].split(',')],int(m[3]))
j+=j_sum('exec','spot.ExecutionReportEventDecoder',fs)+j_sum('md','fut.MDIncrementalRefreshBook46Decoder.NoMDEntriesDecoder',g0)+j_sum('oid','fut.MDIncrementalRefreshBook46Decoder.NoOrderIDEntriesDecoder',g1)
decl='';init='';sets=''
JT={'char':'byte','int8':'byte','uint8':'short','int16':'short','uint16':'int','int32':'int','uint32':'long','int64':'long','uint64':'long'}
for f in of:
    n,k,p,sz,opt,*_=f; c=cc(n); ty=ordr.msg('NewOrderSingle514'); t=next(x.get('type') for x in ty if x.get('name')==n)
    if k=='array': decl+=f'    final byte[] {c} = new byte[{sz}];\n'; init+=f'      for (int i = 0; i < {sz}; i++) {c}[i] = d.{c}(i);\n'; sets+=f'    e.put{n}(s.{c}, 0);\n'
    elif k=='comp': decl+=f'    final long {c};\n'; init+=f'      {c} = d.{c}().mantissa();\n'; sets+=f'    e.{c}().mantissa(s.{c});\n'
    elif k=='set': decl+=f'    final {JT[p]} {c};\n'; init+=f'      {c} = d.{c}().getRaw();\n'; sets+=f'    e.{c}().setRaw(s.{c});\n'
    elif k=='enum': decl+=f'    final ord.{t} {c};\n'; init+=f'      {c} = d.{c}();\n'; sets+=f'    e.{c}(s.{c});\n'
    else: decl+=f'    final {JT[p]} {c};\n'; init+=f'      {c} = d.{c}();\n'; sets+=f'    e.{c}(s.{c});\n'
j+=f'  static final class Order {{\n{decl}    Order(ord.NewOrderSingle514Decoder d) {{\n{init}    }}\n  }}\n  static void order(ord.NewOrderSingle514Encoder e, Order s) {{\n{sets}  }}\n}}\n'
pathlib.Path('generated/Fields.java').write_text(j)
