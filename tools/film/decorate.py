# Invented tapes and their history, for the pictures. Run on state B.
import json,time,random,sys
d=sys.argv[1]+'/'; T=1e12; DAY=86400; now=int(time.time()); random.seed(7)
load=lambda n: json.load(open(d+n)); save=lambda n,v: json.dump(v,open(d+n,'w'),indent=1)
tapes=load('tapes.json')
try: health=load('health.json')
except OSError: health={}
try: act=load('activity.json')
except OSError: act=[]
before=not act
one=next(t for t in tapes if t['name'].endswith('1')); two=next(t for t in tapes if t['name'].endswith('2'))
one['kept']='Office, top shelf'; two['kept']='Safe deposit box'; two['notes']='Second copy. Swap it with the office tape twice a year.'
def tape(serial,name,used,files,kept,days,**k):
    tapes.append(dict(serial=serial,name=name,capacity=2498999877632,free=int(2498999877632-used),used=dict(files=files,bytes=int(used)),made=now-days*DAY-9000,written=now-days*DAY if files else None,cut_off=False,real=True,kept=kept,notes='',program='',key='')|k)
tape('DM23110582','Family archive 2005–2018',2.31*T,184213,'Safe deposit box',212)
tape('DM23110590','Family archive, copy',2.31*T,184213,'Office, top shelf',211)
tape('DM24050133','Video projects',1.84*T,6120,'Studio closet',96)
tape('DM24050148','Client work 2024',0.97*T,41877,'Studio closet',41)
tape('DM19020077','Old backup tape',1.42*T,98311,'Basement box',890)
tape('DM26004417','Spare tape',0,0,'Office, top shelf',3)
def pt(days,kind,name,gb,twice,**k):
    return dict(when=now-days*DAY,kind=kind,name=name,wrote=int(gb*1e9) if kind!='check' else 0,read=int(gb*1e9),twice=None if kind=='check' else twice,write_retries=0,read_retries=0,read_again=0,corrections=random.uniform(120,210),failed=0,hottest=random.randint(38,44),loads=k.pop('loads',4),life_written=int(k.pop('life',2.4)*T),life_read=int(2.2*T),whole=kind in('check','test'),sure=kind=='check')|k
def series(s,name,base,n,step,worse=0):
    health[s]=[pt((n-i)*step+2,'backup' if i%4 else 'check',name,random.uniform(60,420),max(0,base+worse*i/n+random.uniform(-.004,.004)),loads=6+i,life=.4*i+1) for i in range(n)]
series('DM23110582','Family archive',.012,9,40); series('DM23110590','Family archive',.009,8,40)
series('DM24050133','Video projects',.024,12,20); series('DM24050148','Client work',.006,7,14); series('DM19020077','Old backup',.05,10,120,.07)
health['DM26004417']=[pt(3,'test','Drive test',50,.003,loads=2,life=.05)]
for t,base,n in ((one,.004,10),(two,.008,9)):
    mine=health.get(t['serial'],[]); health[t['serial']]=[pt((n-i)*9+1,'backup',"Photos and videos",random.uniform(20,160),max(.0006,base+random.uniform(-.003,.004)),loads=5+i,life=.09*i+.3) for i in range(n)]+[pt(1,'check','',430,0,loads=18,life=1.3)]
for r in act: r['started']-=0
def rec(i,days,kind,name,t,files,b,text='Verified',result='good'):
    r=dict(tapes=[],unknown=0,frozen=0); r.update(id=i,**{'pass':i},kind=kind,name=name,tape=t['serial'],tape_name=t['name'],started=now-int(days*DAY),ended=now-int(days*DAY)+int(b/1.45e8)+200,done=dict(files=files,bytes=int(b)),result=result,text=text,checked=result=='good',unchanged=None,tested=None,folder='',problems=[],problem_count=0); return r
by={t['name']:t for t in tapes}
act=[r for r in act if r['text']!='Second copy not made yet']
for new in [r for r in act if r['text']=='Nothing has changed']: act.remove(new); act.insert(1,new)
extra=[rec(90,1.2,'backup','Client work',by['Client work 2024'],312,18.4e9),rec(89,3.1,'test','Spare tape',by['Spare tape'],0,50e9,'Passed'),rec(88,6.2,'backup','Video projects',by['Video projects'],41,212e9),rec(87,9.4,'restore','Video projects',by['Video projects'],3,38e9,'Restored'),rec(86,13.1,'check','Family archive 2005–2018',by['Family archive 2005–2018'],184213,2.31*T),rec(85,20.3,'backup','Client work',by['Client work 2024'],1204,66e9)]
act=[r for r in act]+extra
for k,r in enumerate(act): r['id']=r['pass']=100-k
if len(act)>1 and act[1]['text']=='Nothing has changed': act[1]['pass']=act[0]['pass']
for r in act:
    if r['kind']=='test': r['tested']=dict(write=1.52e8,read=1.55e8,hottest=43,rewrites=.6,write_retries=0,read_retries=0,warnings=[],write_range=[1.41e8,1.61e8],read_range=[1.45e8,1.62e8],steps=[],took=50400000000,corrections=140.2,read_again=0,marked=False,maker='FUJIFILM',made='2026-03-02',loads=2,life_written=52000000000,life_read=51000000000,life_write_retries=0,failed_writes=0,life_read_retries=0,failed_reads=0)
import re,uuid,os
empty=open('F:/Claude/OpenLTO/target/demo/A/data/books/DM26001417.xml',encoding='utf-8').read()
for t in tapes:
    b=d+f"books/{t['serial']}.xml"
    if not os.path.exists(b): open(b,'w',encoding='utf-8',newline='\n').write(re.sub(r'<volumeuuid>.*?<',f'<volumeuuid>{uuid.uuid4()}<',empty).replace('Photos and videos 1',t['name']))
save('tapes.json',tapes); save('health.json',health); save('activity.json',act)
jobs=json.load(open('F:/Claude/OpenLTO/target/demo/data/jobs.json')); jobs[0]['when']=dict(days=[0,1,2,3,4,5,6],at='02:30',on_tape=False,since=now)
j=json.loads(json.dumps(jobs[0]))
jobs+= [j|dict(name='Client work',wanted=j['wanted']|dict(include=['M:\\Projects']),tape='DM24050148',second='',when=dict(days=[5],at='18:00',on_tape=False,since=now)), j|dict(name='Video projects',wanted=j['wanted']|dict(include=['M:\\Videos']),tape='DM24050133',second='',when=dict(days=[],at='02:30',on_tape=True,since=now))]
save('jobs.json',jobs[1:] if before else jobs); save('settings.json',dict(real_speed=True,theme='dark'))
