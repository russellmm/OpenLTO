# Soft music made here, so that nobody else has rights to it.
import numpy as np, sys, wave
R=48000; secs=float(sys.argv[2]); n=int(secs*R); rng=np.random.default_rng(3)
L=np.zeros(n+R*6); Rr=np.zeros(n+R*6)
f=lambda m:440*2**((m-69)/12); beat=60/84; bar=beat*4
chords=[(50,[62,66,69,73]),(47,[62,66,69,71]),(43,[59,62,66,69]),(45,[61,64,66,69])]
def add(sig,at,pan,g):
    i=int(at*R)
    if i>=n: return
    s=sig[:len(L)-i]*g; L[i:i+len(s)]+=s*np.cos(pan*np.pi/2); Rr[i:i+len(s)]+=s*np.sin(pan*np.pi/2)
def pad(m,d):
    t=np.arange(int((d+1.6)*R))/R; s=sum(np.sin(2*np.pi*f(m)*(1+c)*t+p)/k for c,p,k in((0,0,1),(.0021,1,1.3),(-.0019,2,1.3)))+.22*np.sin(4*np.pi*f(m)*t)
    e=np.minimum(1,t/1.3)*np.clip((d+1.6-t)/1.6,0,1); return s*e*(1+.08*np.sin(2*np.pi*.21*t+m))
def pluck(m):
    t=np.arange(int(1.9*R))/R; return (np.sin(2*np.pi*f(m)*t)+.35*np.sin(4*np.pi*f(m)*t)*np.exp(-5*t)+.12*np.sin(6*np.pi*f(m)*t)*np.exp(-9*t))*np.exp(-2.9*t)*np.minimum(1,t/.004)
bars=int(secs/bar)+1
for b in range(bars):
    root,ch=chords[b%4]; at=b*bar
    for k,m in enumerate(ch): add(pad(m-12*(k==0),bar),at,.25+.17*k,.055)
    t=np.arange(int((bar+.4)*R))/R; add(np.sin(2*np.pi*f(root-12)*t)*np.minimum(1,t/.05)*np.exp(-.5*t)*np.clip((bar+.4-t)/.4,0,1),at,.5,.16)
    if b>=2:
        pat=[0,2,1,3,2,1,3,2] if b%2 else [0,1,2,3,1,2,3,1]
        for k,p in enumerate(pat):
            if (b,k)==(bars-1,0) or rng.random()<.88: add(pluck(ch[p]+12*(rng.random()<.25)),at+k*beat/2,.3+.4*rng.random(),.075*(1 if k%2==0 else .7))
imp=rng.normal(0,1,(2,int(2.4*R)))*np.exp(-np.arange(int(2.4*R))/R*2.6); out=[]
for x,h in zip((L,Rr),imp):
    m=len(x)+len(h); wet=np.fft.irfft(np.fft.rfft(x,m)*np.fft.rfft(h/np.sqrt((h**2).sum()),m),m)[:len(x)]; out.append(x+.30*wet)
a=np.stack(out,1)[:n]; e=np.minimum(1,np.arange(n)/R/1.5)*np.clip((secs-np.arange(n)/R)/3.5,0,1); a*=e[:,None]; a*=.42/np.abs(a).max()
w=wave.open(sys.argv[1],'wb'); w.setnchannels(2); w.setsampwidth(2); w.setframerate(R); w.writeframes((a*32767).astype('<i2').tobytes()); w.close()
