"""Generates the animations in this folder (needs Pillow and NumPy). Run it from here."""
import numpy as np
from PIL import Image, ImageDraw
S=480;N=24
y,x=np.mgrid[0:S,0:S]/S
rng=np.random.default_rng(4)
def save(name,fr):
    ims=[Image.fromarray(np.clip(f,0,255).astype('uint8')) if not isinstance(f,Image.Image) else f for f in fr]
    p=[i.convert('P',palette=Image.ADAPTIVE,colors=96) for i in ims]
    p[0].save(name+'.gif',save_all=True,append_images=p[1:],duration=83,loop=0,optimize=True)
def mix(a,b,t): return np.array(a)*(1-t[...,None])+np.array(b)*t[...,None]
# sea
fr=[]
for k in range(N):
    t=2*np.pi*k/N
    im=mix((250,176,120),(238,108,110),np.clip(1-y/.6,0,1))
    d=np.hypot(x-.5,y-.45); im[d<.17]=(255,232,178)
    for i,c in enumerate([(206,84,112),(150,62,112),(98,48,102),(54,36,82),(28,26,58)]):
        h=.5+i*.1+.018*np.sin(2*np.pi*x*(2+i%2)+t*(1 if i%2 else -1)+i)+.01*np.sin(2*np.pi*x*5+t+i*2)
        im[y>h]=c
    fr.append(im)
save('evening-sea',fr)
# campfire, pixel
G=60;pal=np.array([(18,16,34),(60,22,40),(120,32,36),(190,58,30),(236,112,34),(250,176,58),(255,234,150)])
cx=np.arange(G);env=np.exp(-((cx-29.5)/10.5)**4)
B=[rng.uniform(4.6,7.6,G)*env for _ in range(N)];D=[rng.uniform(.0,.30,(G,G))+.035+.16*np.abs(np.tile(cx,(G,1))-29.5)/20 for _ in range(N)];W=[rng.integers(-1,2,(G,G)) for _ in range(N)]
heat=np.zeros((G+1,G));fr=[]
for k in range(N*6):
    q=k%N;heat[G]=B[q];new=heat.copy()
    for r in range(G):
        p=heat[r+1];i=np.clip(cx+W[q][r]+int(round(np.sin(2*np.pi*(q/N+r/22)))*(r%3==0)),0,G-1)
        new[r]=np.maximum(.5*p[i]+.25*p[np.clip(i-1,0,G-1)]+.25*p[np.clip(i+1,0,G-1)]-D[q][r],0)
    heat=new
    if k>=N*5:
        g=pal[np.clip((heat[:G]+.45).astype(int),0,6)].astype(float)
        full=np.tile(np.array(pal[0],float),(G,G,1)); full[:G-11]=g[11:]
        full[G-11:G-8,13:47]=(92,54,40);full[G-10,16:44]=(66,38,34);full[G-8:,:]=(30,30,48)
        fr.append(Image.fromarray(full.astype('uint8')).resize((S,S),0))
save('campfire',fr)
# rain city
b=[];X=0
while X<S:
    w=int(rng.integers(44,92));b.append((X,w,int(rng.integers(180,310))));X+=w
drops=[(rng.uniform(0,S),rng.uniform(0,S),int(rng.integers(1,3))) for _ in range(95)]
lit=rng.random((40,40));fr=[]
for k in range(N):
    im=Image.fromarray(mix((70,44,112),(20,24,58),1-np.clip(y*1.5,0,1)).astype('uint8'));d=ImageDraw.Draw(im)
    for i,(bx,w,top) in enumerate(b):
        d.rectangle([bx,top,bx+w-4,S],fill=(16,18,40))
        for a,px in enumerate(range(bx+9,bx+w-14,15)):
            for c,py in enumerate(range(top+13,S-50,20)):
                q=lit[(i*3+a)%40,c%40]
                if q>.55:d.rectangle([px,py,px+6,py+9],fill=(255,126,182) if q>.85 else (110,214,232))
    for dx,dy,v in drops:
        yy=(dy+S*v*k/N)%S;d.line([dx,yy,dx-4,yy+21],fill=(150,170,220),width=2)
    fr.append(im)
save('city-rain',fr)
# lava
fr=[];blobs=[(rng.uniform(.25,.75),rng.uniform(0,6.28),rng.uniform(.09,.15),rng.uniform(0,6.28)) for _ in range(7)]
for k in range(N):
    t=2*np.pi*k/N;f=0
    for cx,ph,r,p2 in blobs:
        f=f+r*r/((x-cx-.05*np.sin(t+p2))**2+(y-.5-.38*np.sin(t+ph))**2+1e-4)
    im=mix((36,20,70),(70,26,92),y);im[f>1]=(236,74,110);im[f>1.35]=(250,120,92);im[f>2.2]=(255,190,110);fr.append(im)
save('lava-lamp',fr)
# planet
st=[(rng.integers(0,S),rng.integers(0,S),rng.uniform(0,6.28)) for _ in range(90)];fr=[]
for k in range(N):
    t=2*np.pi*k/N;im=np.tile(np.array((14,20,44),float),(S,S,1))
    for sx,sy,p in st: im[sy:sy+2,sx:sx+2]=150+90*np.sin(t+p)
    u=(x-.5)*np.cos(.35)+(y-.47)*np.sin(.35);v=-(x-.5)*np.sin(.35)+(y-.47)*np.cos(.35)
    e=np.hypot(u,v/.27);ring=((e>.33)&(e<.38))|((e>.395)&(e<.43));r=np.hypot(u,v);pl=r<.23
    band=np.sin(v*44+.9*np.sin(u*9+t));pc=np.where(band[...,None]>.25,np.array((96,196,190.)),np.array((62,150,168.)))
    pc=np.where((np.hypot(u+.07,v+.07)>.235)[...,None],pc*.62,pc)
    im[ring]=(240,200,140);im[pl]=pc[pl];im[ring&(v>0)]=(240,200,140);fr.append(im)
save('ringed-planet',fr)
# aurora
fr=[];sx=rng.integers(0,S,70);sy=rng.integers(0,200,70)
for k in range(N):
    t=2*np.pi*k/N;im=mix((8,14,36),(20,44,66),y)
    im[sy,sx]=210
    for o,c in((.3,(70,230,160)),(.44,(120,110,230))):
        base=o+.07*np.sin(x*7+t+o*9)+.03*np.sin(x*17-t);g=np.exp(-np.clip(base-y,0,1)/.13)*(y<base)*(.65+.35*np.sin(x*60+2*np.sin(t+x*6)))
        g=g+np.exp(-np.clip(y-base,0,1)/.012)*(y>=base)*.7
        im+=np.array(c)*g[...,None]*.8
    im[y>.72+.09*np.abs(np.sin(x*9))*-1+.03*np.sin(x*31)]=(10,16,30);fr.append(im)
save('aurora',fr)
