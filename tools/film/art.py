# Made-up landscapes, so that no real photo is in the pictures or the video.
import numpy as np, os, sys, random
from PIL import Image, ImageFilter
from concurrent.futures import ProcessPoolExecutor
W,H=1800,1200
PAL=[ # sky top, sky bottom, far, near, sun
 ((28,52,102),(250,170,110),(120,92,130),(26,24,44),(255,232,180)),
 ((70,140,205),(214,234,245),(126,158,186),(34,68,62),(255,255,245)),
 ((18,16,48),(120,70,140),(70,48,104),(12,10,26),(250,240,255)),
 ((92,160,190),(252,226,190),(150,170,160),(60,84,50),(255,246,214)),
 ((240,140,90),(255,214,150),(176,96,90),(60,28,42),(255,250,225)),
 ((40,90,120),(170,215,215),(80,130,140),(14,44,54),(250,255,250)),
 ((60,70,130),(250,190,200),(130,110,160),(38,34,70),(255,240,235)),
 ((120,170,210),(240,244,250),(168,186,206),(88,104,122),(255,255,255)),
]
def line(rng,rough,base,amp):
    x=np.linspace(0,1,W); y=np.zeros(W)
    f=1.0
    for o in range(9):
        k=int(3*f)+2; pts=rng.uniform(-1,1,k); y+=np.interp(x,np.linspace(0,1,k),pts)*amp*(rough**o); f*=1.9
    return base+y
def make(a):
    i,path=a; rng=np.random.default_rng(1000+i); p=PAL[i%len(PAL)] if i<8 else PAL[rng.integers(len(PAL))]
    j=lambda c:np.clip(np.array(c)+rng.integers(-14,15,3),0,255).astype(float)
    top,bot,far,near,sun=map(j,p)
    yy,xx=np.mgrid[0:H,0:W].astype(np.float32)
    hz=rng.uniform(.52,.68)*H
    t=np.clip(yy/hz,0,1)[...,None]**1.2
    im=top*(1-t)+bot*t
    sx,sy=rng.uniform(.2,.8)*W,rng.uniform(.35,.85)*hz; r=np.hypot(xx-sx,yy-sy); size=rng.uniform(28,60)
    glow=np.exp(-r/(W*.16))[...,None]*.75; im=im*(1-glow)+sun*glow
    im=np.where((r<size)[...,None],sun,im)
    if p is PAL[2]:
        for _ in range(500):
            a_,b=int(rng.integers(W)),int(rng.integers(int(hz))); im[b:b+2,a_:a_+2]=np.minimum(255,im[b:b+2,a_:a_+2]+rng.uniform(60,200))
    else:
        for _ in range(int(rng.integers(2,7))):  # thin clouds
            cy,cx,cw,ch=rng.uniform(.1,.75)*hz,rng.uniform(0,W),rng.uniform(200,620),rng.uniform(8,26)
            c=np.exp(-((xx-cx)/cw)**2-((yy-cy)/ch)**2)[...,None]*.45; im=im*(1-c)+np.minimum(255,bot+35)*c
    n=int(rng.integers(3,6)); water=rng.random()<.45
    for k in range(n):
        s=k/(n-1); col=far*(1-s)+near*s
        y=line(rng,.52,hz-(1-s)*H*.10+s*H*(.16 if not water else .02),H*(.13-.07*s))
        m=(yy>y[None,:])[...,None]; depth=np.clip((yy-y[None,:])/(H*.4),0,1)[...,None]
        im=np.where(m,col*(1-.28*depth)+bot*.10*(1-s),im)
    if water:
        w=yy>hz+H*.05; ref=im[np.clip((2*(hz+H*.05)-yy).astype(int),0,H-1),np.clip((xx+np.sin(yy/5.5+xx/90)*7).astype(int),0,W-1)]
        im=np.where(w[...,None],ref*.72+near*.18+12,im)
    im+=rng.normal(0,3.2,(H,W,1)); im*=1-.22*(np.hypot((xx-W/2)/W,(yy-H/2)/H)**2*2)[...,None]
    Image.fromarray(np.clip(im,0,255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(.7)).save(path,quality=93)
if __name__=='__main__':
    root=sys.argv[1]; jobs=[]; n=0
    for folder,start,count in (('Photos/2024/Italy',2101,26),('Photos/2024/Norway',3340,22),('Photos/2025/Lake cabin',4102,18),('Photos/2025/Autumn hikes',4877,16),('Photos/2026/Iceland',6210,24)):
        os.makedirs(f'{root}/{folder}',exist_ok=True)
        for k in range(count): jobs.append((n,f'{root}/{folder}/IMG_{start+k*3}.jpg')); n+=1
    with ProcessPoolExecutor(12) as e: list(e.map(make,jobs))
    print(len(jobs))
