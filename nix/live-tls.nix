# A certificate for Discord's names that only the live checks trust.
{ pkgs }:

pkgs.runCommand "sunbird-live-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
  mkdir -p $out && cd $out
  openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 3650 \
    -subj "/CN=sunbird live check"
  openssl req -newkey rsa:2048 -nodes -keyout key.pem -out request.pem -subj "/CN=discord.com"
  # macOS refuses a server certificate good for more than 825 days or with no serverAuth usage.
  printf '%s\n' "subjectAltName=DNS:discord.com,DNS:*.discord.com,DNS:*.discord.gg,DNS:*.discordapp.com,DNS:*.discordapp.net,DNS:*.discord.media" \
    extendedKeyUsage=serverAuth basicConstraints=CA:FALSE > names
  openssl x509 -req -in request.pem -CA ca.pem -CAkey ca.key -CAcreateserial -out cert.pem \
    -days 800 -extfile names
  cat cert.pem key.pem > proxy.pem
''
