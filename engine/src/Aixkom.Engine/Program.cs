using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Security.Cryptography;
using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Core.Naming;
using EcommerceImageCompressor.Core.Planning;
using EcommerceImageCompressor.Imaging;
using EcommerceImageCompressor.Infrastructure.FileSystem;
using EcommerceImageCompressor.Infrastructure.Persistence;

namespace Aixkom.Engine;

public static class Program
{
    public static readonly JsonSerializerOptions JsonOptions=new(){PropertyNamingPolicy=JsonNamingPolicy.SnakeCaseLower,PropertyNameCaseInsensitive=true,DefaultIgnoreCondition=JsonIgnoreCondition.WhenWritingNull};
    static void Emit(object value){Console.WriteLine(JsonSerializer.Serialize(value,JsonOptions));Console.Out.Flush();}
    public static async Task<int> Main(string[] args)
    {
        Console.OutputEncoding=new UTF8Encoding(false);
        var success=0;var failed=0;var total=0;
        using var cancellation=new CancellationTokenSource();
        try
        {
            if(args.Length!=1)throw new ArgumentException("用法：Aixkom.Engine.exe <request.json>");
            var request=JsonSerializer.Deserialize<JobRequest>(await File.ReadAllTextAsync(args[0]),JsonOptions)
                ?? throw new ArgumentException("任务文件无效。");
            Validate(request);
            var options=request.Settings;
            var rulesPath=string.IsNullOrWhiteSpace(request.RulesPath)?Path.Combine(AppContext.BaseDirectory,"rules","platform_rules.json"):request.RulesPath;
            var catalog=await new JsonRuleStore(rulesPath).LoadAsync();
            var selectedRules=catalog.AllRules.Where(r=>request.RuleKeys.Contains(JsonRuleStore.StableRuleKey(r))||request.RuleKeys.Contains(r.RuleId)).ToArray();
            if(request.RuleKeys.Any(key=>!selectedRules.Any(r=>key==JsonRuleStore.StableRuleKey(r)||key==r.RuleId)))throw new ArgumentException("有选中的规格不存在，请重新选择。");
            if(selectedRules.Any(r=>!r.Enabled))throw new ArgumentException("有选中的规格已停用，请重新选择。");
            if(options.OutputMode!="compression"&&selectedRules.Length==0)throw new ArgumentException("请至少选择一项平台规格。");
            if(request.Operation=="preview"&&request.Items.Count!=1)throw new ArgumentException("预览一次只接受一张图片。");
            if(request.Operation=="estimate"&&request.Items.Count>1)
                request.Items=[request.Items.OrderByDescending(i=>File.Exists(i.Path)?new FileInfo(i.Path).Length:-1).First()];
            if(request.Operation=="preview"&&selectedRules.Length>1)selectedRules=[selectedRules[0]];
            var variants=WatermarkVariants(request);
            if(request.Operation=="preview")variants=[variants[0]];
            var descriptors=DescribeTasks(selectedRules,options,request.Operation=="preview")
                .SelectMany(d=>variants.Select(variant=>(d.Key,d.CompressionOnly,Variant:variant))).ToArray();
            total=request.Items.Sum(item=>descriptors.Count(d=>IsSelected(request,item.Path,d.Key,d.CompressionOnly,d.Variant)));
            using var timer=new Timer(_=>{if(!string.IsNullOrEmpty(request.CancelFile)&&File.Exists(request.CancelFile))cancellation.Cancel();},null,0,100);
            var token=cancellation.Token;
            using var composer=variants.Contains("with")?new WatermarkComposer(request.Watermark):null;
            var markedRenderer=new SkiaImageRenderer(composer is null?null:composer.Apply);
            var plainRenderer=new SkiaImageRenderer();
            using var analyzer=new OpenCvSubjectAnalyzer();
            var inspector=new SkiaImageInspector();
            var naming=new NamingPolicy();
            var planner=new GenerationPlanner(naming);
            var allocator=new SafeTaskPathAllocator(new SafeOutputPathPolicy(),naming);
            var writer=new AtomicOutputWriter(overwriteExisting:false);
            var reserved=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            Emit(new{type="started",total});
            foreach(var item in request.Items)
            {
                token.ThrowIfCancellationRequested();
                var expected=descriptors.Where(d=>IsSelected(request,item.Path,d.Key,d.CompressionOnly,d.Variant)).ToArray();
                if(expected.Length==0)continue;
                try
                {
                    var outputRoot=GroupedOutputRoot(request.OutputDir,options.OutputLayout=="commerce_v12"?"":item.OutputGroup);
                    var metadata=await inspector.InspectAsync(item.Path,token);
                    if(metadata.Size.Pixels>100_000_000)throw new ArgumentException("图片超过 1 亿像素，请先缩小后处理。");
                    var itemRules=selectedRules.Length==0?[CompressionRule(metadata.Size,options)]:selectedRules;
                    itemRules=itemRules.Select(r=>AdjustRule(r,options)).ToArray();
                    var asset=new ImageAsset{AssetId=Guid.NewGuid().ToString("N"),Path=Path.GetFullPath(item.Path),Size=metadata.Size,FileSizeKb=metadata.FileSizeKb,
                        ProcessingMode=ParseMode(string.IsNullOrEmpty(item.FitMode)?options.FitMode:item.FitMode)};
                    var sku=string.IsNullOrWhiteSpace(item.Sku)?Path.GetFileNameWithoutExtension(item.Path):item.Sku;
                    var originalBytes=item.OriginalSizeBytes is > 0 ? item.OriginalSizeBytes.Value : new FileInfo(asset.Path).Length;
                    var plan=planner.Plan(new GenerationRequest{
                        Assets=[asset],Rules=itemRules,Sku=sku,OutputRoot=outputRoot,SelectedPlatforms=itemRules.Select(r=>r.PlatformCode).Distinct().ToArray(),
                        DirectRuleMode=true,TargetFileKb=options.CompressionTarget=="percent"?1:options.TargetKb>0?options.TargetKb:null,
                        CompressionOnlyMode=options.OutputMode=="compression",IncludeCompressionOnly=options.OutputMode is "both" or "compression",
                        CompressionWidth=options.Width>0?options.Width:null,CompressionHeight=options.Height>0?options.Height:null,
                        UnifyRatio=options.UnifyRatio>0?options.UnifyRatio:null,UnifyRatioStrategy=LegacyEnumCodec.ParseRatioCropStrategy(options.Anchor)});
                    var plannedTasks=(request.Operation=="preview"?plan.Tasks.Take(1):plan.Tasks).ToArray();
                    SubjectAnalysis? cachedSubject=null;
                    foreach(var variant in variants)
                    {
                        var selectedTasks=plannedTasks.Where(task=>IsSelected(request,asset.Path,TaskRuleKey(task),task.CompressionOnly,variant)).ToArray();
                        var variantRoot=variants.Length>1?GroupedOutputRoot(outputRoot,variant=="with"?"有水印":"无水印"):outputRoot;
                        var tasks=request.Operation!="export"||options.OutputLayout=="commerce_v12"?selectedTasks:allocator.Allocate(variantRoot,sku,selectedTasks);
                        foreach(var plannedTask in tasks)
                        {
                        // Preserve the legacy KB field for compression copies; the
                        // new target resolver also enforces percentage/KB plus rule caps.
                        var task=plannedTask with{TargetFileKb=plannedTask.CompressionOnly?plannedTask.TargetFileKb:null};
                        var targetBytes=ResolveTargetBytes(task,options,originalBytes);
                        token.ThrowIfCancellationRequested();
                        try
                        {
                            var analysis=task.Rule.UseSubjectDetection?(cachedSubject??=await analyzer.AnalyzeAsync(asset.Path,token)):new SubjectAnalysis{ImageSize=asset.Size,SubjectBox=new IntRect(0,0,asset.Size.Width,asset.Size.Height)};
                            var renderer=variant=="with"?markedRenderer:plainRenderer;
                            var rendered=await renderer.RenderAsync(new RenderRequest(asset.Path,task.Rule.Size,
                                new ProcessPlan{Mode=asset.ProcessingMode,PaddingStrategy=task.Rule.PaddingStrategy,Analysis=analysis},task.Rule,
                                task.TargetFileKb,task.CompressionOnly,null,task.UnifyRatio,"",task.UnifyRatioStrategy,task.CompressionWidth,task.CompressionHeight,targetBytes),token);
                            string? outputPath=null;
                            if(request.Operation!="estimate")
                            {
                                outputPath=request.Operation=="preview"?Path.ChangeExtension(Path.GetFullPath(request.PreviewPath),rendered.Extension)
                                    :options.OutputLayout=="commerce_v12"?CommerceOutputPath(request,sku,task,variant,rendered,reserved):task.OutputPath;
                                if(Path.GetFullPath(asset.Path).Equals(outputPath,StringComparison.OrdinalIgnoreCase))throw new ArgumentException("输出文件不能与原图相同。");
                                if(request.Operation=="preview")await new AtomicOutputWriter().WriteAsync(outputPath,rendered.Data,token);
                                else await writer.WriteAsync(outputPath,rendered.Data,token);
                            }
                            double? limit=targetBytes/1024d;
                            var warnings=(rendered.Warnings??[]).ToList();
                            bool bytesOk=targetBytes is null or <=0||rendered.Data.Length<=targetBytes.Value;
                            if(!bytesOk&&!warnings.Any(w=>w.Contains("超出目标")))warnings.Add("压缩后仍超出目标大小限制，请放宽体积或调整尺寸。");
                            var expectedSize=rendered.IntendedSize??task.Rule.Size;
                            bool dimensionsOk=rendered.Size==expectedSize;
                            if(!task.CompressionOnly)dimensionsOk=dimensionsOk&&rendered.Size.Width>=task.Rule.MinSourceWidth&&rendered.Size.Height>=task.Rule.MinSourceHeight;
                            if(!dimensionsOk)warnings.Add($"输出尺寸 {rendered.Size.Width}×{rendered.Size.Height} 未达到本次目标 {expectedSize.Width}×{expectedSize.Height} 或规则最小尺寸，需要复核。");
                            success++;
                            Emit(new{type="result",path=outputPath,source=asset.Path,width=rendered.Size.Width,height=rendered.Size.Height,size_kb=rendered.FileSizeKb,limit_kb=limit,
                                original_size_kb=originalBytes/1024d,target_percent=options.CompressionTarget=="percent"?(double?)options.TargetPercent:null,
                                watermark_variant=variant,estimated=request.Operation=="estimate",
                                compliant=bytesOk&&dimensionsOk,warnings,expected_width=expectedSize.Width,expected_height=expectedSize.Height,rule_key=TaskRuleKey(task),compression_only=task.CompressionOnly});
                        }
                        catch(OperationCanceledException){throw;}
                        catch(Exception e){failed++;EmitFailure(item.Path,TaskRuleKey(task),task.CompressionOnly,variant,e);}
                        }
                    }
                }
                catch(OperationCanceledException){throw;}
                catch(Exception e){foreach(var d in expected){failed++;EmitFailure(item.Path,d.Key,d.CompressionOnly,d.Variant,e);}}
            }
            Emit(new{type="done",total,success,failed,cancelled=false});return failed>0?2:0;
        }
        catch(OperationCanceledException){Emit(new{type="done",total,success,failed,cancelled=true});return 3;}
        catch(Exception e){Emit(new{type="error",error=e.Message});Emit(new{type="done",total,success,failed=Math.Max(failed,1),cancelled=false});return 1;}
    }
    static string TaskRuleKey(ScheduledTask task)=>JsonRuleStore.StableRuleKey(task.CompressionOnly
        ?task.Rule with{FolderName=task.Rule.FolderName[..^"-只压缩".Length]}:task.Rule);
    static (string Key,bool CompressionOnly)[] DescribeTasks(ImageRule[] rules,ExportSettings settings,bool preview)
    {
        var selected=rules.Length==0?[CompressionRule(new ImageSize(1,1),settings)]:rules;
        var result=new List<(string,bool)>();
        foreach(var rule in selected)
        {
            var key=JsonRuleStore.StableRuleKey(rule);
            if(settings.OutputMode!="compression")result.Add((key,false));
            if(settings.OutputMode is "both" or "compression")
            {
                if(settings.TargetKb>0||settings.CompressionTarget=="percent"||rule.MaxFileKb is not null)result.Add((key,true));
            }
        }
        return (preview?result.Take(1):result).ToArray();
    }
    static string[] WatermarkVariants(JobRequest request)=>request.Settings.WatermarkMode switch
    {
        "with"=>["with"],"without"=>["without"],"both"=>["with","without"],
        _=>[request.Watermark.Enabled?"with":"without"],
    };
    static bool IsSelected(JobRequest request,string source,string key,bool compressionOnly,string variant)=>request.OnlyTasks is null||request.OnlyTasks.Any(t=>
        Path.GetFullPath(t.Source).Equals(Path.GetFullPath(source),StringComparison.OrdinalIgnoreCase)&&t.RuleKey==key&&t.CompressionOnly==compressionOnly&&
        (string.IsNullOrEmpty(t.WatermarkVariant)||t.WatermarkVariant==variant));
    static void EmitFailure(string source,string key,bool compressionOnly,string variant,Exception error)=>Emit(new{type="result",source=Path.GetFullPath(source),rule_key=key,compression_only=compressionOnly,watermark_variant=variant,error=error.Message,compliant=false,warnings=Array.Empty<string>()});
    static long? ResolveTargetBytes(ScheduledTask task,ExportSettings settings,long originalBytes)
    {
        long? ruleLimit=task.Rule.MaxFileKb is >0?task.Rule.MaxFileKb.Value*1024L:null;
        if(settings.CompressionTarget=="percent")
        {
            var percentLimit=Math.Max(1,(long)Math.Floor(originalBytes*settings.TargetPercent/100d));
            return !task.CompressionOnly&&ruleLimit.HasValue?Math.Min(percentLimit,ruleLimit.Value):percentLimit;
        }
        if(settings.CompressionTarget=="kb"&&settings.TargetKb>0)
        {
            var manual=settings.TargetKb*1024L;
            return !task.CompressionOnly&&ruleLimit.HasValue?Math.Min(manual,ruleLimit.Value):manual;
        }
        return task.TargetFileKb is >0?task.TargetFileKb.Value*1024L:ruleLimit;
    }
    static string SafeSegment(string? value,string fallback="未命名")
    {
        var source=(value??"").Normalize(NormalizationForm.FormC);
        const string reserved = "\\/:\"*?<>|";
        var result=new string(source.Select(c=>c<' '||reserved.Contains(c)?'_':c).ToArray()).Trim().TrimEnd('.',' ');
        if(result.Length==0||result is "." or "..")result=fallback;
        var stem=result.Split('.')[0].ToUpperInvariant();
        if(IsDeviceName(stem))result="_"+result;
        if(result.Length>80)result=result[..80];
        if(result!=source&&!string.IsNullOrWhiteSpace(source))result+="_"+Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(source)))[..8].ToLowerInvariant();
        return result;
    }
    static bool IsDeviceName(string device)=>device is "CON" or "PRN" or "AUX" or "NUL" or "CLOCK$"||
        device.Length==4&&(device.StartsWith("COM")||device.StartsWith("LPT"))&&"123456789¹²³".Contains(device[3]);
    static string RatioName(ImageSize size)
    {
        int a=size.Width,b=size.Height;while(b!=0){var next=a%b;a=b;b=next;}
        return $"{size.Width/a}比{size.Height/a}";
    }
    static string CommerceOutputPath(JobRequest request,string sku,ScheduledTask task,string variant,RenderedImage rendered,ISet<string> reserved)
    {
        var name=task.Rule.ImageType+task.Rule.FolderName;
        var ratio=name.Contains("详情")?"详情图":RatioName(task.Rule.Size)+(name.Contains("白底")?"白底图":name.Contains("导购")?"导购图":"");
        if(task.CompressionOnly)
        {
            if(request.Settings.OutputMode=="both")ratio+="-压缩副本";
            else ratio=request.Settings.Width>0||request.Settings.Height>0||request.Settings.UnifyRatio>0?RatioName(rendered.IntendedSize??rendered.Size):"原尺寸";
        }
        var group=Path.Combine("商品图压缩",SafeSegment(request.Watermark.WatermarkName,"AIXKOM"),variant=="with"?"有水印":"无水印",SafeSegment(sku,"商品"),SafeSegment(ratio));
        var directory=GroupedOutputRoot(request.OutputDir,group);
        var stem=SafeSegment(Path.GetFileNameWithoutExtension(task.Asset.Path),"图片");
        for(var index=1;index<1000000;index++)
        {
            var candidate=Path.Combine(directory,$"{stem}_{index:D2}{rendered.Extension}");
            if(!File.Exists(candidate)&&!Directory.Exists(candidate)&&reserved.Add(candidate))return candidate;
        }
        throw new IOException("同名结果过多，请选择新的输出位置。");
    }
    static ProcessingMode ParseMode(string mode)=>mode switch{"contain"=>ProcessingMode.Padding,_=>LegacyEnumCodec.ParseProcessingMode(mode)};
    static string GroupedOutputRoot(string outputDir,string group)
    {
        var root=Path.GetFullPath(outputDir);
        if(string.IsNullOrEmpty(group))return root;
        if(Path.IsPathRooted(group))throw new ArgumentException("分类目录必须是相对目录。");
        var parts=group.Split(['/','\\']);
        var invalid=Path.GetInvalidFileNameChars();
        foreach(var part in parts)
        {
            if(string.IsNullOrWhiteSpace(part)||part is "." or ".."||part!=part.TrimEnd(' ','.')||part.Length>120||part.IndexOfAny(invalid)>=0)
                throw new ArgumentException("分类目录名称无效。");
            var device=part.Split('.')[0].TrimEnd(' ').ToUpperInvariant();
            if(IsDeviceName(device))
                throw new ArgumentException("分类目录不能使用 Windows 保留名称。");
        }
        var destination=Path.GetFullPath(Path.Combine(new[]{root}.Concat(parts).ToArray()));
        var prefix=Path.TrimEndingDirectorySeparator(root)+Path.DirectorySeparatorChar;
        if(!destination.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))throw new ArgumentException("分类目录超出输出位置。");
        // Do not follow a pre-existing junction/symbolic link inside a group.
        var current=root;
        foreach(var part in parts)
        {
            current=Path.Combine(current,part);
            if(Directory.Exists(current)&&(File.GetAttributes(current)&FileAttributes.ReparsePoint)!=0)
                throw new ArgumentException("分类目录不能指向目录链接，请选择普通文件夹。");
        }
        return destination;
    }
    static ImageRule CompressionRule(ImageSize size,ExportSettings settings)=>new(){PlatformCode="custom",PlatformName="压缩图片",FolderName="压缩",ImageType="压缩",Width=size.Width,Height=size.Height,MaxFileKb=settings.TargetKb>0?settings.TargetKb:3072,
        QualityMin=78,QualityMax=95,NamingTemplate="{sku}_{index:02d}.{ext}",MinSourceWidth=0,MinSourceHeight=0};
    static ImageRule AdjustRule(ImageRule rule,ExportSettings settings)=>settings.Padding switch
    {
        "solid"=>rule with{PaddingStrategy=PaddingStrategy.Solid},
        "sample"=>rule with{PaddingStrategy=PaddingStrategy.SampledBackground},
        "blur"=>rule with{PaddingStrategy=PaddingStrategy.BlurredExtend},
        "mirror"=>rule with{PaddingStrategy=PaddingStrategy.MirrorExtend},_=>rule,
    };
    static void Validate(JobRequest request)
    {
        if(request.Operation is not ("preview" or "export" or "estimate"))throw new ArgumentException("任务类型无效。");
        if(request.Items.Count==0)throw new ArgumentException("请添加商品图片。");
        if(request.Items.Count>10000)throw new ArgumentException("单次最多处理 10000 张图片。");
        if(request.Settings.OutputMode is not ("platform" or "compression" or "both"))throw new ArgumentException("导出方式无效。");
        if(request.Settings.WatermarkMode is not ("" or "with" or "without" or "both"))throw new ArgumentException("水印输出方式无效。");
        if(request.Settings.CompressionTarget is not ("rules" or "percent" or "kb"))throw new ArgumentException("压缩目标无效。");
        if(!double.IsFinite(request.Settings.TargetPercent)||request.Settings.TargetPercent is <1 or >100)throw new ArgumentException("体积百分比范围为 1–100。");
        if(request.Settings.OutputLayout is not ("" or "commerce_v12"))throw new ArgumentException("输出目录结构无效。");
        if(request.Settings.TargetKb<0||request.Settings.Width<0||request.Settings.Height<0||request.Settings.Width>30000||request.Settings.Height>30000||request.Settings.UnifyRatio<0||request.Settings.UnifyRatio>20)throw new ArgumentException("尺寸或体积参数超出范围。");
        if(request.Operation=="preview"&&string.IsNullOrWhiteSpace(request.PreviewPath))throw new ArgumentException("预览路径不能为空。");
        if(request.Operation=="export"&&string.IsNullOrWhiteSpace(request.OutputDir))throw new ArgumentException("输出目录不能为空。");
        if(string.IsNullOrWhiteSpace(request.OutputDir))request.OutputDir=request.Operation=="estimate"?Path.GetTempPath():Path.GetDirectoryName(Path.GetFullPath(request.PreviewPath))!;
        if(request.OnlyTasks?.Any(t=>string.IsNullOrWhiteSpace(t.Source)||string.IsNullOrWhiteSpace(t.RuleKey))==true)throw new ArgumentException("重试任务标识无效。");
        if(request.OnlyTasks?.Any(t=>t.WatermarkVariant is not (null or "" or "with" or "without"))==true)throw new ArgumentException("重试水印版本无效。");
        foreach(var item in request.Items)
        {
            if(string.IsNullOrWhiteSpace(item.Path))throw new ArgumentException("输入图片路径不能为空。");
            if(Path.IsPathRooted(item.RelativeDir)||item.RelativeDir.Split(['/','\\']).Contains(".."))throw new ArgumentException("相对目录无效。");
        }
    }
}
