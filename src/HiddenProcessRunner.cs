using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace AIUsageTray
{
    /// <summary>
    /// Runs CLI tools (agy, gh) completely silently using native Win32 CreateProcessW
    /// with CREATE_NO_WINDOW + STARTF_USESHOWWINDOW (SW_HIDE) + redirected anonymous pipes.
    /// Avoids ConPTY (which spawns a separate conhost.exe headless host that can flicker on Windows 11)
    /// and sets a clean non-git WorkingDirectory to prevent unnecessary child git.exe spawns.
    /// </summary>
    public static class HiddenProcessRunner
    {
        private static readonly Regex AnsiRegex = new Regex(
            @"\x1B(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1B]*(?:\x07|\x1B\\)|[@-Z\\-_])",
            RegexOptions.Compiled);

        private const uint CREATE_NO_WINDOW = 0x08000000;
        private const int STARTF_USESHOWWINDOW = 0x00000001;
        private const int STARTF_USESTDHANDLES = 0x00000100;
        private const short SW_HIDE = 0;
        private const uint WAIT_OBJECT_0 = 0x00000000;
        private const uint HANDLE_FLAG_INHERIT = 0x00000001;

        [StructLayout(LayoutKind.Sequential)]
        private struct SECURITY_ATTRIBUTES
        {
            public int nLength;
            public IntPtr lpSecurityDescriptor;
            public int bInheritHandle;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct STARTUPINFO
        {
            public int cb;
            public string lpReserved;
            public string lpDesktop;
            public string lpTitle;
            public int dwX;
            public int dwY;
            public int dwXSize;
            public int dwYSize;
            public int dwXCountChars;
            public int dwYCountChars;
            public int dwFillAttribute;
            public int dwFlags;
            public short wShowWindow;
            public short cbReserved2;
            public IntPtr lpReserved2;
            public IntPtr hStdInput;
            public IntPtr hStdOutput;
            public IntPtr hStdError;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct PROCESS_INFORMATION
        {
            public IntPtr hProcess;
            public IntPtr hThread;
            public int dwProcessId;
            public int dwThreadId;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CreatePipe(out SafeFileHandle hReadPipe, out SafeFileHandle hWritePipe, ref SECURITY_ATTRIBUTES lpPipeAttributes, int nSize);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetHandleInformation(SafeFileHandle hObject, uint dwMask, uint dwFlags);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool CreateProcessW(
            string lpApplicationName,
            StringBuilder lpCommandLine,
            IntPtr lpProcessAttributes,
            IntPtr lpThreadAttributes,
            bool bInheritHandles,
            uint dwCreationFlags,
            IntPtr lpEnvironment,
            string lpCurrentDirectory,
            ref STARTUPINFO lpStartupInfo,
            out PROCESS_INFORMATION lpProcessInformation);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool TerminateProcess(IntPtr hProcess, uint uExitCode);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        public static string RunSilent(string exePath, string arguments, int timeoutMs, out string error)
        {
            error = null;
            string workDir = GetCleanWorkingDir();

            string win32Out;
            if (TryRunWin32NoWindow(exePath, arguments, workDir, timeoutMs, out win32Out, out error))
            {
                return win32Out;
            }

            return RunWithManagedFallback(exePath, arguments, workDir, timeoutMs, out error);
        }

        private static string GetCleanWorkingDir()
        {
            try
            {
                string dir = SettingsStore.SettingsDir;
                if (!Directory.Exists(dir)) Directory.CreateDirectory(dir);
                return dir;
            }
            catch
            {
                return Path.GetTempPath();
            }
        }

        private static bool TryRunWin32NoWindow(string exePath, string arguments, string workDir, int timeoutMs, out string output, out string error)
        {
            output = null;
            error = null;

            SafeFileHandle inRead = null, inWrite = null;
            SafeFileHandle outRead = null, outWrite = null;
            SafeFileHandle errRead = null, errWrite = null;
            PROCESS_INFORMATION pi = new PROCESS_INFORMATION();

            try
            {
                SECURITY_ATTRIBUTES sa = new SECURITY_ATTRIBUTES();
                sa.nLength = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES));
                sa.bInheritHandle = 1;

                if (!CreatePipe(out inRead, out inWrite, ref sa, 0)) return false;
                if (!CreatePipe(out outRead, out outWrite, ref sa, 0)) return false;
                if (!CreatePipe(out errRead, out errWrite, ref sa, 0)) return false;

                // Ensure parent ends are NOT inherited by child
                SetHandleInformation(inWrite, HANDLE_FLAG_INHERIT, 0);
                SetHandleInformation(outRead, HANDLE_FLAG_INHERIT, 0);
                SetHandleInformation(errRead, HANDLE_FLAG_INHERIT, 0);

                STARTUPINFO si = new STARTUPINFO();
                si.cb = Marshal.SizeOf(typeof(STARTUPINFO));
                si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
                si.wShowWindow = SW_HIDE;
                si.hStdInput = inRead.DangerousGetHandle();
                si.hStdOutput = outWrite.DangerousGetHandle();
                si.hStdError = errWrite.DangerousGetHandle();

                string cmdStr = "\"" + exePath + "\"" + (string.IsNullOrEmpty(arguments) ? "" : (" " + arguments));
                StringBuilder cmdLine = new StringBuilder(cmdStr);

                bool ok = CreateProcessW(
                    null,
                    cmdLine,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    true,
                    CREATE_NO_WINDOW,
                    IntPtr.Zero,
                    workDir,
                    ref si,
                    out pi);

                // Close child-side ends in parent immediately
                inRead.Dispose(); inRead = null;
                outWrite.Dispose(); outWrite = null;
                errWrite.Dispose(); errWrite = null;
                // Close stdin write end so child gets immediate EOF on stdin
                inWrite.Dispose(); inWrite = null;

                if (!ok) return false;

                Task<string> outTask = Task.Run(delegate
                {
                    try
                    {
                        using (FileStream fs = new FileStream(outRead, FileAccess.Read, 4096, false))
                        using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                        {
                            return sr.ReadToEnd();
                        }
                    }
                    catch { return ""; }
                });

                Task<string> errTask = Task.Run(delegate
                {
                    try
                    {
                        using (FileStream fs = new FileStream(errRead, FileAccess.Read, 4096, false))
                        using (StreamReader sr = new StreamReader(fs, Encoding.UTF8))
                        {
                            return sr.ReadToEnd();
                        }
                    }
                    catch { return ""; }
                });

                uint waitRes = WaitForSingleObject(pi.hProcess, (uint)timeoutMs);
                if (waitRes != WAIT_OBJECT_0)
                {
                    TerminateProcess(pi.hProcess, 1);
                    error = "zaman aşımı";
                }

                try { Task.WaitAll(new Task[] { outTask, errTask }, 2000); } catch { }
                output = StripAnsi(outTask.IsCompleted ? outTask.Result : "");
                return error == null;
            }
            catch
            {
                return false;
            }
            finally
            {
                if (pi.hThread != IntPtr.Zero) CloseHandle(pi.hThread);
                if (pi.hProcess != IntPtr.Zero) CloseHandle(pi.hProcess);
                if (inRead != null) inRead.Dispose();
                if (inWrite != null) inWrite.Dispose();
                if (outRead != null) outRead.Dispose();
                if (outWrite != null) outWrite.Dispose();
                if (errRead != null) errRead.Dispose();
                if (errWrite != null) errWrite.Dispose();
            }
        }

        private static string RunWithManagedFallback(string exePath, string arguments, string workDir, int timeoutMs, out string error)
        {
            error = null;
            try
            {
                ProcessStartInfo psi = new ProcessStartInfo
                {
                    FileName = exePath,
                    Arguments = arguments,
                    WorkingDirectory = workDir,
                    UseShellExecute = false,
                    RedirectStandardInput = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    CreateNoWindow = true,
                    WindowStyle = ProcessWindowStyle.Hidden,
                    StandardOutputEncoding = Encoding.UTF8
                };

                using (Process p = Process.Start(psi))
                {
                    if (p == null) return null;
                    try { p.StandardInput.Close(); } catch { }
                    Task<string> outTask = p.StandardOutput.ReadToEndAsync();
                    Task<string> errTask = p.StandardError.ReadToEndAsync();
                    if (!p.WaitForExit(timeoutMs))
                    {
                        try { p.Kill(); } catch { }
                        error = "zaman aşımı";
                        return null;
                    }
                    return StripAnsi(outTask.Result);
                }
            }
            catch (Exception ex)
            {
                error = ex.Message;
                return null;
            }
        }

        public static string StripAnsi(string text)
        {
            if (string.IsNullOrEmpty(text)) return "";
            string cleaned = AnsiRegex.Replace(text, "");
            return cleaned.Replace("\r", "");
        }
    }
}
