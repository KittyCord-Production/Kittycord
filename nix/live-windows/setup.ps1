param($disk)

$names = "discord.com", "gateway.discord.gg", "remote-auth-gateway.discord.gg", "cdn.discordapp.com", "media.discordapp.net", "status.discord.com", "latency.discord.media"
Add-Content -Path "$env:windir\System32\drivers\etc\hosts" -Value ($names | ForEach-Object { "10.0.2.100 $_" })

$authority = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2("$disk\fake\ca.pem")
$roots = New-Object System.Security.Cryptography.X509Certificates.X509Store("Root", "LocalMachine")
$roots.Open("ReadWrite")
$roots.Add($authority)
$roots.Close()

# Validation OS has no cmdkey, and Discord reads its token from Credential Manager.
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public class Credentials {
   [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
   public struct Credential {
      public int Flags;
      public int Type;
      public string TargetName;
      public string Comment;
      public System.Runtime.InteropServices.ComTypes.FILETIME LastWritten;
      public int BlobSize;
      public IntPtr Blob;
      public int Persist;
      public int AttributeCount;
      public IntPtr Attributes;
      public string TargetAlias;
      public string UserName;
   }

   [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
   public static extern bool CredWriteW(ref Credential credential, int flags);

   public static void Put(string target, string user, string secret) {
      var bytes = Encoding.Unicode.GetBytes(secret);
      var blob = Marshal.AllocHGlobal(bytes.Length);
      Marshal.Copy(bytes, 0, blob, bytes.Length);
      var credential = new Credential { Type = 1, TargetName = target, UserName = user, Blob = blob, BlobSize = bytes.Length, Persist = 2 };
      if (!CredWriteW(ref credential, 0)) throw new Exception("CredWriteW " + target + ": " + Marshal.GetLastWin32Error());
   }
}
"@

foreach ($service in "com.discord.libdiscord.storage", "com.discord.libdiscord.storage.integrated") {
   foreach ($name in "1:token", "multi:1:token") {
      [Credentials]::Put("$name.$service", $name, ("0" * 70))
   }
}
