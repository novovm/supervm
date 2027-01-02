// Windows desktop host for the existing, per-profile ASAS supervisor.
// Only the tray owns the supervisor's stdin. No public control port or key.
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Windows.Forms;

internal sealed class AsasTray : ApplicationContext
{
    private readonly NotifyIcon icon = new NotifyIcon();
    private readonly Icon badge = CreateIcon();
    private readonly ContextMenuStrip menu = new ContextMenuStrip();
    private readonly ToolStripMenuItem status = new ToolStripMenuItem();
    internal readonly ToolStripMenuItem StartService = new ToolStripMenuItem("启动服务");
    internal readonly ToolStripMenuItem StopService = new ToolStripMenuItem("停止服务");
    internal readonly ToolStripMenuItem ExitTray = new ToolStripMenuItem("退出 ASAS");
    private readonly System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer();
    private readonly ProcessStartInfo info;
    private readonly string label;
    private Process child;
    private bool stopping, quitting;
    private DateTime retryAt;
    private int retrySeconds = 1;
    private volatile string phase;

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    private static extern bool DestroyIcon(IntPtr icon);

    private static Icon CreateIcon()
    {
        using (var image = new Bitmap(32, 32))
        using (var g = Graphics.FromImage(image))
        using (var brush = new SolidBrush(Color.FromArgb(49, 72, 225)))
        using (var pen = new Pen(Color.White, 3.5f)) {
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
            g.FillEllipse(brush, 0, 0, 32, 32);
            g.DrawLines(pen, new Point[] { new Point(8, 25), new Point(16, 7), new Point(24, 25) });
            g.DrawLine(pen, 11, 19, 21, 19);
            IntPtr handle = image.GetHicon();
            try { return (Icon)Icon.FromHandle(handle).Clone(); }
            finally { DestroyIcon(handle); }
        }
    }

    [STAThread]
    private static int Main(string[] args)
    {
        if (args.Length < 2 || args.Length > 3) return 2;
        string root = Path.GetFullPath(args[0]).TrimEnd('\\');
        string key;
        using (var sha = SHA256.Create())
            key = BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(root.ToUpperInvariant())));
        bool first;
        using (var guard = new Mutex(true, @"Local\NOVOVM-ASAS-" + key, out first))
        {
            if (!first) return 0;
            Application.EnableVisualStyles();
            using (var tray = new AsasTray(AppDomain.CurrentDomain.BaseDirectory, root,
                       Guid.Parse(args[1]), args.Length == 3 ? Guid.Parse(args[2]) : Guid.Empty))
                Application.Run(tray);
        }
        return 0;
    }

    internal AsasTray(string home, string root, Guid adapter, Guid alternate)
    {
        label = "ASAS · " + new DirectoryInfo(root).Parent.Name;
        var script = Path.Combine(home, "Start-AsasNativeRoute.ps1");
        var exe = Path.Combine(home, "novovm-rendezvous-service.exe");
        var shell = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                                 "PowerShell", "7", "pwsh.exe");
        info = new ProcessStartInfo(shell, "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden" +
            " -File \"" + script + "\" -Managed -Root \"" + root + "\" -Executable \"" + exe +
            "\" -AdapterId " + adapter +
            (alternate == Guid.Empty ? "" : " -AlternateIPv4AdapterId " + alternate)) {
            WorkingDirectory = home, CreateNoWindow = true, UseShellExecute = false,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true
        };
        status.Enabled = false;
        menu.Items.AddRange(new ToolStripItem[] {status, new ToolStripSeparator(),
            StartService, StopService, new ToolStripSeparator(), ExitTray});
        StartService.Click += delegate { Start(); };
        StopService.Click += delegate { Stop(false); };
        ExitTray.Click += delegate { Stop(true); };
        icon.ContextMenuStrip = menu;
        icon.Icon = badge;
        icon.Visible = true;
        timer.Interval = 400;
        timer.Tick += delegate { RefreshState(); };
        timer.Start();
        Start();
    }

    private void ShowState(string text)
    {
        var caption = label + " · " + text;
        if (status.Text != caption) {
            status.Text = caption;
            icon.Text = caption.Substring(0, Math.Min(63, caption.Length));
        }
        StartService.Enabled = child == null && !quitting;
        StopService.Enabled = (child != null || retryAt != default(DateTime)) && !stopping;
        ExitTray.Enabled = !quitting;
    }

    private void Start()
    {
        if (child != null || quitting) return;
        retryAt = default(DateTime);
        var worker = new Process { StartInfo = info };
        phase = "starting";
        worker.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
            if (sender == child && (e.Data == "ready" || e.Data == "starting" ||
                e.Data == "recovering" || e.Data == "draining")) phase = e.Data;
        };
        // Drain errors without echoing config paths, IPC or application data.
        worker.ErrorDataReceived += delegate { };
        try {
            worker.Start();
            child = worker;
            worker.BeginOutputReadLine();
            worker.BeginErrorReadLine();
            ShowState("正在启动");
        } catch {
            if (child != null) worker.StandardInput.Close();
            worker.Dispose();
            child = null;
            ShowState("启动失败");
        }
    }

    private void Stop(bool exit)
    {
        quitting |= exit;
        retryAt = default(DateTime);
        if (child == null) {
            if (quitting) ExitThread();
            else ShowState("已停止");
            return;
        }
        if (!stopping) {
            stopping = true;
            try { child.StandardInput.Close(); } catch (IOException) { }
        }
        ShowState("正在停止");
    }

    private void RefreshState()
    {
        if (child == null) {
            if (retryAt != default(DateTime) && DateTime.UtcNow >= retryAt) Start();
            return;
        }
        if (child.HasExited) {
            bool stopped = stopping && child.ExitCode == 0;
            if (!stopping && !quitting) {
                retryAt = DateTime.UtcNow.AddSeconds(retrySeconds);
                retrySeconds = Math.Min(60, retrySeconds * 2);
            }
            child.Dispose();
            child = null;
            stopping = false;
            ShowState(stopped ? "已停止" : retryAt != default(DateTime) ? "正在恢复" : "停止异常");
            if (quitting) ExitThread();
            return;
        }
        if (phase == "ready") retrySeconds = 1;
        ShowState(stopping ? (phase == "draining" ? "等待任务完成" : "正在停止") :
            phase == "ready" ? "已就绪" : phase == "recovering" ? "正在恢复" : "正在启动");
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing) {
            timer.Dispose();
            icon.Visible = false;
            icon.Dispose();
            badge.Dispose();
            menu.Dispose();
            if (child != null) {
                try { child.StandardInput.Close(); } catch (IOException) { }
                child.Dispose();
            }
        }
        base.Dispose(disposing);
    }
}
