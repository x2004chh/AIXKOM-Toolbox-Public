using System;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Windows.Forms;
using Microsoft.Win32;

static class Launcher {
    const string Title = "AIXKOM 电商工具箱";
    const string Web = "MicrosoftEdgeWebView2RuntimeInstallerX64.exe";
    const string Vc = "vc_redist.x64.exe";
    static readonly string Root = AppDomain.CurrentDomain.BaseDirectory;
    static string Join(params string[] names) { return Path.Combine(names); }
    static bool WebReady() {
        const string Clients = @"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        foreach (RegistryHive hive in new [] {RegistryHive.LocalMachine, RegistryHive.CurrentUser})
            foreach (RegistryView view in new [] {RegistryView.Registry32, RegistryView.Registry64})
                using (RegistryKey key = RegistryKey.OpenBaseKey(hive,view))
                using (RegistryKey reg = key.OpenSubKey(Clients)) {
                    Version ver;
                    if (reg!=null && Version.TryParse(reg.GetValue("pv") as string,out ver) && ver.Major>0) return true;
                }
        return false;
    }
    static bool VcReady() {
        foreach (string file in new [] {"msvcp140.dll","vcruntime140.dll","vcruntime140_1.dll","vcomp140.dll"})
            if (!File.Exists(Path.Combine(Environment.SystemDirectory,file))) return false;
        return true;
    }
    static void Verify(string path,string hash) {
        if (!File.Exists(path)) throw new Exception("缺少文件 "+Path.GetFileName(path)+"。请先完整解压压缩包，保留文件夹结构。");
        using (SHA256 h = SHA256.Create())
        using (var f = File.OpenRead(path)) {
            if (BitConverter.ToString(h.ComputeHash(f)).Replace("-","")!=hash.ToUpperInvariant())
                throw new Exception("文件校验失败，请重新解压官方私有仓库中的压缩包。\n"+Path.GetFileName(path));
        }
    }
    static bool Confirm(string message) {
        return DialogResult.Yes==MessageBox.Show(message,Title,MessageBoxButtons.YesNo,MessageBoxIcon.Question);
    }
    static void Install(string file,string sha,string arg) {
        var path=Join(Root,"系统组件",file);
        Verify(path,sha);
        using (var p=Process.Start(new ProcessStartInfo(path,arg){UseShellExecute=true,WorkingDirectory=Path.GetDirectoryName(path)})) {
            p.WaitForExit();
            if (p.ExitCode==3010) throw new Exception("组件安装完成，请重启电脑后再次打开工具箱。");
        }
    }
    [STAThread]
    static int Main(string[] args) {
        bool check = args.Length==1 && args[0]=="--check";
        try {
            var app=Join(Root,"成品","自用版","aixkom-toolbox-rustdev.exe");
            Verify(app,"422A711021DF6374B3162E784AB71CD3B324952ABD312E027DF20180C6798BE1");
            if (check) {
                Verify(Join(Root,"系统组件",Web),"6CC7C2C8B4B220AAC1D593AA80B1BEC425933CFC5C57F2A0156409FC13580E01");
                Verify(Join(Root,"系统组件",Vc),"7ACA0477C32519E54D888102ECF02495C8C05F83D61858A73BF75958DDC29835");
                return (WebReady()?0:2)+(VcReady()?0:4);
            }
            if (!WebReady()) {
                if (!Confirm("首次启动需要 Microsoft Edge WebView2。现在运行随包附带的微软离线安装程序吗？")) return 2;
                Install(Web,"6CC7C2C8B4B220AAC1D593AA80B1BEC425933CFC5C57F2A0156409FC13580E01","/install");
                if (!WebReady()) throw new Exception("尚未检测到 WebView2。请在“系统组件”中安装 WebView2 后重试。");
            }
            if (!VcReady() && Confirm("未检测到完整的 Visual C++ 运行库，可能影响 GPU 加速。现在打开微软安装程序吗？选“否”可继续启动。"))
                Install(Vc,"7ACA0477C32519E54D888102ECF02495C8C05F83D61858A73BF75958DDC29835","/install");
            Directory.CreateDirectory(Join(Root,"录像库缓存","media"));
            Process.Start(new ProcessStartInfo(app){UseShellExecute=false,WorkingDirectory=Path.GetDirectoryName(app)});
            return 0;
        } catch (Exception e) {
            if (!check) MessageBox.Show(e.Message,Title,MessageBoxButtons.OK,MessageBoxIcon.Warning);
            return 1;
        }
    }
}
