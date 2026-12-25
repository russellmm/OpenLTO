import json,subprocess,time,urllib.request,os,sys
R='F:/Claude/OpenLTO/target/demo'; W='F:/Claude/OpenLTO/target/release/examples/window-server.exe'; port='8796'
def ask(name,/,**a):
    r=urllib.request.Request(f'http://127.0.0.1:{port}/call/{name}',json.dumps(a).encode(),{'X-OpenLTO':'1'})
    o=json.load(urllib.request.urlopen(r,timeout=120))
    if 'ok' in o: return o['ok']
    raise SystemExit(name+': '+o['error'])
os.environ['PRETEND_SPEED']='25'
class Server:
    def __init__(s,tape): s.p=subprocess.Popen([W,port,R+'/data',f'{R}/{tape}'],stdout=subprocess.DEVNULL)
    def __enter__(s):
        for _ in range(80):
            try: ask('job'); return
            except OSError: time.sleep(.1)
    def __exit__(s,*a): s.p.terminate(); s.p.wait()
def wait():
    while (j:=ask('job')):
        if j.get('need'): ask('next_tape',tape='')
        time.sleep(.1)
    r=ask('everything')['activity'][0]; print(r['name'],r['tape_name'],r['result'],r['text'],r['ended']-r['started'],'s')
def drive():
    while (d:=ask('drive'))['state']!='ready': time.sleep(.3)
    return d['tape']
job=dict(name='Photos and videos',wanted={'include':['M:\\Photos','M:\\Videos']},check=True)
def renumber():
    for n in (1,2):
        with Server(f'tape{n}'): drive()
        p=f'{R}/tape{n}/cartridge.txt'; s=open(p).read().replace('PRETEND01',f'DM2600{n}417'); open(p,'w',newline='\n').write(s)
import shutil
if __name__=='__main__':
    renumber(); shutil.rmtree(R+'/data'); os.makedirs(R+'/data')
    serial={}
    for n,name in ((1,'Photos and videos 1'),(2,'Photos and videos 2')):
        with Server(f'tape{n}'):
            t=drive(); print(t); serial[n]=t['serial']
            ask('prepare_tape',tape=t['serial'],typed=t.get('label') or t['serial'],name=name)
    json.dump(serial,open(R+'/serials.json','w'))
    for n in ('data','tape1','tape2'):
        shutil.rmtree(f'{R}/A/{n}',ignore_errors=True); shutil.copytree(f'{R}/{n}',f'{R}/A/{n}')
    # Both copies, for what comes after.
    with Server('tape1'):
        drive(); ask('backup',**job,tape=serial[1],second=serial[2]); wait()
    with Server('tape2'):
        drive(); ask('backup',**job,tape=serial[1],second=serial[2]); wait()
