# Finds pictures the browser tiled with copies of themselves: OpenLTO's name is in them more than once.
import sys,glob
from PIL import Image,ImageChops,ImageStat
for g in sys.argv[1:]:
    for p in sorted(glob.glob(g)):
        im=Image.open(p).convert('L'); w,h=im.size; top=im.crop((0,0,30,h)); k=im.crop((20,20,130,60)); bad=False
        for x in (w//2,w*750//1920,w*2//5,w//3):
            for dx in (0,): bad|=ImageStat.Stat(ImageChops.difference(k,im.crop((20+x,20,130+x,60)))).mean[0]<6 and ImageStat.Stat(k).stddev[0]>15
        side=im.crop((0,0,200,h)); 
        for y in range(200,h-60,1):
            if ImageStat.Stat(ImageChops.difference(k.crop((0,0,110,40)),side.crop((20,y,130,y+40)))).mean[0]<4: bad=True; break
        if bad: print('tiled',p)
print('checked')
