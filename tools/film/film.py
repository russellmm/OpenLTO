# Puts the film together:  film.py FOLDER OUT.mp4 [still SECONDS...]     CRF=26 makes it smaller. GitHub takes 10 MB.
import json,sys,math,functools,subprocess,os
from multiprocessing import Pool
from PIL import Image,ImageDraw,ImageFont,ImageFilter
W,H,FPS=1920,1080,30
WX,WY,WW,WH=184,44,1552,873         # OpenLTO's window
IN,OUT=sys.argv[1:3]
font=lambda name,size: ImageFont.truetype(f'C:/Windows/Fonts/{name}.ttf',size)
ease=lambda t: (lambda t:t*t*(3-2*t))(max(0,min(1,t)))
soft=lambda t: 1-(1-max(0,min(1,t)))**3
def build():
    segs=[]; caps=[]; t=0
    def seg(d,**k):
        nonlocal t; segs.append(dict(t0=t,t1=t+d,**k)); t+=d
    def cap(text):
        if caps and caps[-1][1] is None: caps[-1][1]=t
        caps.append([t,None,text])
    seg(4.2,kind='title')
    folder=IN
    for name in ('choose','live','green','later','internet','rest'):
        for e in json.load(open(f'{folder}/{name}.json',encoding='utf-8')):
            if 'say' in e: cap(e['say'])
            elif 'live' in e:
                groups=[]
                for s,f,step,*done in e['live']:
                    # Winding the tape back is a part of checking, and there's nothing to see.
                    g='wait' if step not in('writing','checking') or step=='checking' and done==[0] else step
                    if not groups or groups[-1][0]!=g: groups.append((g,[]))
                    groups[-1][1].append((s,f'{folder}/{f}'))
                for g,fr in groups:
                    if len(fr)>1: seg({'wait':1.1,'writing':7,'checking':5.5}[g],kind='live',frames=fr)
            else:
                img=f"{folder}/{e['img']}"; img=BAD.get(e['img'],img)
                seg(e['secs'],kind='ui',img=img,move=e.get('move'),still=e.get('still'),zoom=e.get('zoom'))
        if name in('green','later','internet'): seg(.01,kind='gap')
    caps[-1][1]=t
    seg(8.2,kind='more'); seg(5.2,kind='end')
    return segs,caps,t
BAD={}
SEGS=CAPS=None; TOTAL=0
@functools.lru_cache(12)
def pic(p): return Image.open(p).convert('RGB')
@functools.lru_cache(1)
def backdrop():
    im=Image.new('RGB',(W,H)); px=ImageDraw.Draw(im)
    for y in range(H):
        k=y/H; px.line((0,y,W,y),fill=tuple(int(a*(1-k)+b*k) for a,b in zip((52,30,68),(20,13,28))))
    g=Image.new('L',(W,H)); ImageDraw.Draw(g).ellipse((W*.15,-H*.55,W*.85,H*.45),fill=70); im.paste((120,78,150),mask=g.filter(ImageFilter.GaussianBlur(170))); return im
@functools.lru_cache(1)
def framed():
    im=backdrop().copy(); s=Image.new('L',(W,H)); ImageDraw.Draw(s).rounded_rectangle((WX-4,WY+10,WX+WW+4,WY+WH+26),22,fill=170); im.paste((6,3,10),mask=s.filter(ImageFilter.GaussianBlur(26))); return im
@functools.lru_cache(1)
def corners():
    m=Image.new('L',(WW*3,WH*3)); ImageDraw.Draw(m).rounded_rectangle((0,0,WW*3-1,WH*3-1),42,fill=255); return m.resize((WW,WH),Image.LANCZOS)
def text(im,xy,s,f,color=(255,255,255),alpha=1,anchor='mm'):
    if alpha<=0: return
    l=Image.new('L',im.size); ImageDraw.Draw(l).text(xy,s,font=f,fill=int(255*min(1,alpha)),anchor=anchor); im.paste(color,mask=l)
def logo(size):
    n=size*4; im=Image.new('RGBA',(n,n)); d=ImageDraw.Draw(im); d.rounded_rectangle((0,0,n-1,n-1),n//4,fill=(110,72,136,255)); c=n/2
    r=n*.29; d.ellipse((c-r,c-r,c+r,c+r),outline=(255,255,255,255),width=int(n*.086)); r=n*.086; d.ellipse((c-r,c-r,c+r,c+r),fill=(255,255,255,255)); return im.resize((size,size),Image.LANCZOS)
def reel(im,cx,cy,r,full,turn,alpha):
    n=int(r*2+8); s=2; l=Image.new('RGBA',(n*s,n*s)); d=ImageDraw.Draw(l); c=n*s/2
    def ring(q,col): d.ellipse((c-q*s,c-q*s,c+q*s,c+q*s),fill=col)
    ring(r,(90,64,110,255)); ring(r*(.36+.6*full),(112,82,84,255)); ring(r*.33,(222,204,234,255))
    for k in range(6):
        a=turn+k*math.pi/3; x,y=c+math.cos(a)*r*.2*s,c+math.sin(a)*r*.2*s; q=r*.055*s; d.ellipse((x-q,y-q,x+q,y+q),fill=(52,34,66,255))
    ring(r*.07,(52,34,66,255)); l=l.resize((n,n),Image.LANCZOS); m=l.getchannel('A').point(lambda v:int(v*alpha)); im.paste(l.convert('RGB'),(int(cx-n/2),int(cy-n/2)),m)
def cards(kind,t,d):
    im=backdrop().copy(); out=ease((d-t)/.5)
    if kind=='title':
        # All there from the first frame on, because that's what a player shows until somebody starts it.
        a=out; k=t/d; dr=ImageDraw.Draw(im,'RGBA'); lx,rx,y=W/2-560,W/2+560,430
        dr.line((lx,y+168,W/2-60,y+292,W/2+60,y+292,rx,y+168),fill=(150,112,116,int(255*a)),width=5,joint='curve')
        reel(im,lx,y,170,1-.35*k,t*2.6,a); reel(im,rx,y,170,.12+.35*k,t*3.1,a)
        g=logo(150); im.paste(g,(W//2-75,270),g.getchannel('A').point(lambda v:int(v*a)))
        text(im,(W/2,520),'OpenLTO',font('seguisb',118),alpha=a); text(im,(W/2,830),'Tape backup for Windows and Linux',font('segoeui',50),(226,212,236),a)
    elif kind=='more':
        text(im,(W/2,170),'And there’s more',font('seguisb',72),alpha=ease(t/.5)*out)
        L=['Backups that span several tapes','A second copy on another tape','Automatic backups on a schedule','Files that other programs have open','Previews of your photos and videos','Copy a tape, even with one drive','Recover tapes from Uranium Backup','The same data in Windows and Linux']
        for i,s in enumerate(L):
            q=t-.5-.32*i; a=ease(q/.45)*out; x,y=230+(i%2)*760,330+(i//2)*140+16*(1-soft(q/.5))
            if a<=0: continue
            l=Image.new('L',im.size); d2=ImageDraw.Draw(l); d2.ellipse((x,y-27,x+54,y+27),fill=int(255*a)); im.paste((58,148,104),mask=l)
            l=Image.new('L',im.size); ImageDraw.Draw(l).line((x+15,y+1,x+24,y+11,x+40,y-10),fill=int(255*a),width=6,joint='curve'); im.paste((255,255,255),mask=l)
            text(im,(x+78,y),s,font('segoeui',35),alpha=a,anchor='lm')
        text(im,(W/2,960),'Your tapes use LTFS, an open standard. Other LTFS programs can read them, too.',font('segoeui',36),(226,212,236),ease((t-3.4)/.6)*out)
    else:
        a=ease(t/.6)*ease((d-t)/1.1); g=logo(190); im.paste(g,(W//2-95,250),g.getchannel('A').point(lambda v:int(v*a)))
        text(im,(W/2,560),'OpenLTO',font('seguisb',104),alpha=a); text(im,(W/2,672),'Back up to tape, and get your files back',font('segoeui',46),(226,212,236),ease((t-.4)/.6)*ease((d-t)/1.1))
        text(im,(W/2,790),'Free, for Windows and Linux: github.com/russellmm/OpenLTO',font('segoeui',38),(255,255,255),ease((t-.7)/.6)*ease((d-t)/1.1)); text(im,(W/2,1000),'The files, tapes and tape drive in this video are made up. It shows version 1.3.11 (built Dec 27, 2026).',font('segoeui',28),(176,158,190),ease((t-.8)/.6)*ease((d-t)/1.1))
    return im
CUR=[(0,0),(0,17),(4,13.3),(6.8,19.6),(9.6,18.4),(6.9,12.2),(12.2,12.2)]
def view(s,t):  # The part of the window that's shown: x, y and width in CSS pixels
    z=s.get('zoom')
    if not z: return (0,0,1280)
    x,y,w,h=z; h=min(h,718-y); k=min(1.55,1280*.92/max(w,1),720*.92/max(h,1)); k=max(1.12,k); vw=1280/k; vh=720/k
    return (max(0,min(1280-vw,x+w/2-vw/2)),max(0,min(720-vh,y+h/2-vh/2)),vw)
def ui(i,t):
    s=SEGS[i]; q=t-s['t0']; prev=SEGS[i-1] if i else None
    if s['kind']=='live': fr=s['frames']; k=q/(s['t1']-s['t0']); at=fr[0][0]+(fr[-1][0]-fr[0][0])*k; im=pic(min(fr,key=lambda f:abs(f[0]-at))[1])
    else: im=pic(s['img'])
    v0=view(prev,0) if prev and prev['kind'] in('ui','live') else (0,0,1280); v1=view(s,0); e=ease(q/.75); v=[a+(b-a)*e for a,b in zip(v0,v1)]
    if prev and prev['kind']=='ui' and s['kind']!='live' and q<.2 and s['t1']-s['t0']>.3 and prev['img']!=s['img']: im=Image.blend(pic(prev['img']),im,ease(q/.2))
    box=(v[0]*1.5,v[1]*1.5,(v[0]+v[2])*1.5,(v[1]+v[2]*9/16)*1.5); im=im.resize((WW,WH),Image.LANCZOS if v[2]>1279 else Image.BICUBIC,box=box)
    return im,v
def frame(n):
    t=n/FPS; i=next((k for k,s in enumerate(SEGS) if s['t0']<=t<s['t1']),len(SEGS)-1); s=SEGS[i]
    if s['kind']=='gap': i+=1; s=SEGS[i]
    if s['kind'] in('title','more','end'): return cards(s['kind'],t-s['t0'],s['t1']-s['t0'])
    im=framed().copy(); w,v=ui(i,t); k=WW/v[2]; a=1
    # The mouse stays where it was last.
    pos=(760,420); start=pos; click=None
    for e in SEGS[:i]:
        if e.get('move'): pos=tuple(e['move']); click=None if e.get('still') else (e['t1'],pos)
    if s.get('move'):
        q=ease((t-s['t0'])/(s['t1']-s['t0']-.12)); m=s['move']; bend=math.sin(q*math.pi)*18; pos=(pos[0]+(m[0]-pos[0])*q+bend*.4,pos[1]+(m[1]-pos[1])*q-bend)
    d=ImageDraw.Draw(w,'RGBA'); X=lambda p:((p[0]-v[0])*k,(p[1]-v[1])*k)
    if click and s['kind']!='live' and 0<=t-click[0]<.45:
        q=(t-click[0])/.45; r=8+34*soft(q); x,y=X(click[1]); d.ellipse((x-r,y-r,x+r,y+r),outline=(214,178,240,int(230*(1-q))),width=5)
    if s['kind']!='live':
        x,y=X(pos); z=1.75; n4=4; c=Image.new('L',(40*n4,48*n4)); pts=[((a_*z+4)*n4,(b*z+4)*n4) for a_,b in CUR]; ImageDraw.Draw(c).polygon(pts,fill=255); edge=c.filter(ImageFilter.MaxFilter(13)).resize((40,48),Image.LANCZOS); c=c.resize((40,48),Image.LANCZOS)
        w.paste((20,14,26),(int(x-4),int(y-4)),edge); w.paste((255,255,255),(int(x-4),int(y-4)),c)
    else:
        d.rounded_rectangle((WW-196,WH-62,WW-24,WH-22),20,fill=(20,12,28,215),outline=(150,120,172,255)); d.text((WW-110,WH-43),'Time-lapse',font=font('seguisb',22),fill=(255,255,255),anchor='mm')
    im.paste(w,(WX,WY),corners())
    for c0,c1,s_ in CAPS:
        if c0<=t<c1+.01:
            q=min(ease((t-c0)/.4),ease((c1-t)/.25)); text(im,(W/2,990+12*(1-soft((t-c0)/.4))),s_,font('seguisb',42),alpha=q)
    # In from the title, and out to the last cards.
    first,last=SEGS[0]['t1'],SEGS[-2]['t0']; f=min(ease((t-first)/.5),ease((last-t)/.5))
    return im if f>=1 else Image.blend(backdrop(),im,f)
def init(b):
    global SEGS,CAPS,TOTAL,BAD
    BAD=b; SEGS,CAPS,TOTAL=build()
def raw(n): return frame(n).tobytes()
if __name__=='__main__':
    bad=json.loads(os.environ.get('BAD','{}')); init(bad); print('seconds',round(TOTAL,1))
    if len(sys.argv)>3:
        for x in sys.argv[4:]: frame(int(float(x)*FPS)).save(f'{OUT}-{x}.png')
        sys.exit()
    here=os.path.dirname(os.path.abspath(__file__)); subprocess.run([os.environ.get('NUMPY_PYTHON',sys.executable),here+'/music.py',OUT+'.wav',str(TOTAL)],check=True)
    p=subprocess.Popen(['ffmpeg','-v','error','-y','-f','rawvideo','-pix_fmt','rgb24','-s',f'{W}x{H}','-r',str(FPS),'-i','-','-i',OUT+'.wav','-c:v','libx264','-preset','slow','-crf',os.environ.get('CRF','23'),'-tune','animation','-pix_fmt','yuv420p','-c:a','aac','-b:a','160k','-shortest','-movflags','+faststart','-metadata','title=OpenLTO: an introduction',OUT],stdin=subprocess.PIPE)
    with Pool(24,init,(bad,)) as pool:
        for b in pool.imap(raw,range(int(TOTAL*FPS)),8): p.stdin.write(b)
    p.stdin.close(); p.wait(); print('done',os.path.getsize(OUT)//1000,'KB')
