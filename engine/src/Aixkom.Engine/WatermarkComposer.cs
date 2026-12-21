using SkiaSharp;
using EcommerceImageCompressor.Imaging;

namespace Aixkom.Engine;

public sealed class WatermarkComposer : IDisposable
{
    private readonly WatermarkSettings settings;
    private readonly SKBitmap mark;
    public WatermarkComposer(WatermarkSettings settings)
    {
        this.settings = settings;
        if(!double.IsFinite(settings.WidthPercent) || settings.WidthPercent is < 0.1 or > 100
           || settings.HeightPercent is { } height && (!double.IsFinite(height) || height is < 0.1 or > 100)
           || settings.Opacity is < 1 or > 100
           || settings.Margin is < 0 or > 25 || settings.Angle is < -90 or > 90
           || !double.IsFinite(settings.XPercent) || !double.IsFinite(settings.YPercent)
           || settings.XPercent is < 0 or > 100 || settings.YPercent is < 0 or > 100)
            throw new ArgumentException("水印参数超出范围。");
        if(settings.Position is not ("左上" or "上中" or "右上" or "左中" or "居中" or "右中" or "左下" or "下中" or "右下" or "自由"))
            throw new ArgumentException("水印位置无效。");
        if(settings.Color is not ("保持原色" or "纯白" or "纯黑"))
            throw new ArgumentException("水印颜色无效。");
        if(settings.Kind == "文字水印") mark = MakeText(settings.Text);
        else if(settings.Kind == "图片水印")
        {
            using var decoded=SkiaBitmapCodec.DecodeOriented(settings.ImagePath);
            // JPEG/RGB PNG decode with opaque alpha. Convert before removing white
            // so transparent interior pixels remain transparent when composited.
            mark=new SKBitmap(decoded.Width,decoded.Height,SKColorType.Rgba8888,SKAlphaType.Premul);
            using var canvas=new SKCanvas(mark);
            canvas.Clear(SKColors.Transparent);
            canvas.DrawBitmap(decoded,0,0,new SKSamplingOptions(SKFilterMode.Nearest,SKMipmapMode.None));
        }
        else throw new ArgumentException("水印类型无效。");
        var pixels = mark.Pixels;
        int left=mark.Width, top=mark.Height, right=-1, bottom=-1;
        for(var y=0;y<mark.Height;y++) for(var x=0;x<mark.Width;x++)
        {
            var i=y*mark.Width+x; var p=pixels[i]; var alpha=(int)p.Alpha;
            if(settings.RemoveWhite && settings.Kind=="图片水印")
            {
                int neutral=Math.Min(p.Red,Math.Min(p.Green,p.Blue));
                alpha=alpha*Math.Clamp((250-neutral)*255/20,0,255)/255;
            }
            var rgb=settings.Color=="纯黑"?SKColors.Black:settings.Color=="纯白"?SKColors.White:p;
            pixels[i]=new SKColor(rgb.Red,rgb.Green,rgb.Blue,(byte)alpha);
            if(alpha>0){left=Math.Min(left,x);right=Math.Max(right,x);top=Math.Min(top,y);bottom=Math.Max(bottom,y);}
        }
        mark.Pixels=pixels;
        if(right<left){mark.Dispose();throw new ArgumentException("水印完全透明，请关闭去白底或更换素材。");}
        if(settings.Trim && settings.Kind=="图片水印")
        {
            var trimmed=new SKBitmap(right-left+1,bottom-top+1,SKColorType.Rgba8888,SKAlphaType.Premul);
            using(var canvas=new SKCanvas(trimmed)){canvas.Clear(SKColors.Transparent);canvas.DrawBitmap(mark,-left,-top,new SKSamplingOptions(SKFilterMode.Nearest,SKMipmapMode.None));}
            mark.Dispose();mark=trimmed;
        }
    }
    private static SKBitmap MakeText(string text)
    {
        if(string.IsNullOrWhiteSpace(text)||text.Length>100)throw new ArgumentException("水印文字需要 1–100 字符。");
        using var typeface=SKTypeface.FromFamilyName(OperatingSystem.IsMacOS()?"PingFang SC":"Microsoft YaHei",SKFontStyle.Bold);
        using var font=new SKFont(typeface,160){Edging=SKFontEdging.Antialias};
        using var paint=new SKPaint{Color=SKColors.White,IsAntialias=true};
        var bounds=new SKRect();font.MeasureText(text,out bounds,paint);
        var bitmap=new SKBitmap(Math.Max(1,(int)Math.Ceiling(bounds.Width)+4),Math.Max(1,(int)Math.Ceiling(bounds.Height)+4),SKColorType.Rgba8888,SKAlphaType.Premul);
        using var canvas=new SKCanvas(bitmap);canvas.Clear(SKColors.Transparent);
        canvas.DrawText(text,2-bounds.Left,2-bounds.Top,SKTextAlign.Left,font,paint);canvas.Flush();return bitmap;
    }
    public void Apply(SKBitmap image, SKRect contentBounds)
    {
        var frameWidth = (int)contentBounds.Width;
        var frameHeight = (int)contentBounds.Height;
        double width=Math.Max(1,Math.Round(frameWidth*settings.WidthPercent/100.0));
        double height=Math.Max(1,Math.Round(settings.HeightPercent is { } hp?frameHeight*hp/100.0:mark.Height*width/mark.Width));
        if(height>Math.Max(frameWidth,frameHeight)*8)throw new ArgumentException("水印过于狭长，请裁切素材。");
        double radians=settings.Angle*Math.PI/180.0;
        double cosine=Math.Round(Math.Cos(radians),15),sine=Math.Round(Math.Sin(radians),15);
        double rawWidth=Math.Abs(width*cosine)+Math.Abs(height*sine);
        double rawHeight=Math.Abs(width*sine)+Math.Abs(height*cosine);
        // Pillow's expand=True rotation rounds both sides of its bounding box.
        double bw=settings.Angle==0?width:Math.Abs(settings.Angle)==90?height:Math.Ceiling(width/2+rawWidth/2)-Math.Floor(width/2-rawWidth/2);
        double bh=settings.Angle==0?height:Math.Abs(settings.Angle)==90?width:Math.Ceiling(height/2+rawHeight/2)-Math.Floor(height/2-rawHeight/2);
        using var canvas=new SKCanvas(image);
        // Clip before translating so tiled or oversized marks stop exactly at the photo edges.
        canvas.ClipRect(contentBounds);
        canvas.Translate(contentBounds.Left, contentBounds.Top);
        using var paint=new SKPaint{Color=SKColors.White.WithAlpha((byte)Math.Round(settings.Opacity*255/100.0)),IsAntialias=true};
        void Draw(double x,double y)
        {
            canvas.Save();canvas.Translate((float)(x+bw/2),(float)(y+bh/2));canvas.RotateDegrees(settings.Angle);
            canvas.DrawBitmap(mark,new SKRect((float)(-width/2),(float)(-height/2),(float)(width/2),(float)(height/2)),new SKSamplingOptions(SKCubicResampler.Mitchell),paint);canvas.Restore();
        }
        if(settings.Tiled)
        {
            var stepX=bw+Math.Round(Math.Max(frameWidth*.06,bw*.22));var stepY=Math.Max(bh+Math.Round(frameWidth*.12),Math.Round(frameWidth*.19));
            var row=0;for(var y=Math.Floor(-bh/2);y<frameHeight;y+=stepY,row++)
                for(var x=Math.Floor(-bw/2)+(row%2==0?0:Math.Floor(stepX/2));x<frameWidth;x+=stepX)Draw(x,y);
        }
        else
        {
            var inset=Math.Round(Math.Min(frameWidth,frameHeight)*settings.Margin/100.0);
            var x=settings.Position.StartsWith('左')?inset:settings.Position.StartsWith('右')?frameWidth-bw-inset:Math.Floor((frameWidth-bw)/2);
            var y=settings.Position.EndsWith('上')||settings.Position=="上中"?inset:settings.Position.EndsWith('下')||settings.Position=="下中"?frameHeight-bh-inset:Math.Floor((frameHeight-bh)/2);
            if(settings.Position=="自由")
            {
                x=ClampToFrame(Math.Round(frameWidth*settings.XPercent/100.0-bw/2),bw,frameWidth);
                y=ClampToFrame(Math.Round(frameHeight*settings.YPercent/100.0-bh/2),bh,frameHeight);
            }
            Draw(x,y);
        }
        canvas.Flush();
    }
    private static double ClampToFrame(double origin,double length,double frame)=>
        length>frame?Math.Floor((frame-length)/2):Math.Clamp(origin,0,frame-length);
    public void Dispose()=>mark.Dispose();
}
