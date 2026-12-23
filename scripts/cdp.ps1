# Minimal CDP client for verifying the running app via WebView2 remote debugging.
# Usage: . .\scripts\cdp.ps1; Invoke-Cdp 'document.title'
#        Invoke-Cdp 'a.click(); document.body.children.length'   (statements OK; last expr is the value)
#        Invoke-Cdp 'fetch(...)...'  (promises awaited automatically)

$script:CdpPort = 9222

function Get-CdpPage {
    param([int]$Port = $script:CdpPort)
    $json = (Invoke-WebRequest -Uri "http://127.0.0.1:$Port/json" -UseBasicParsing).Content | ConvertFrom-Json
    $page = $json | Where-Object { $_.type -eq 'page' } | Select-Object -First 1
    if (-not $page) { throw "no page target on port $Port" }
    return $page
}

function Save-CdpScreenshot {
    param(
        [Parameter(Mandatory)] [string]$OutPath,
        [int]$Port = $script:CdpPort
    )
    $page = Get-CdpPage -Port $Port
    $ws = [System.Net.WebSockets.ClientWebSocket]::new()
    $ct = [System.Threading.CancellationToken]::None
    $ws.ConnectAsync([Uri]$page.webSocketDebuggerUrl, $ct).Wait()

    $msg = '{"id":1,"method":"Page.captureScreenshot","params":{"format":"png"}}'
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($msg)
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $ct).Wait()

    $buf = New-Object byte[] 8MB
    $sb = [System.Text.StringBuilder]::new()
    while ($true) {
        $res = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), $ct).Result
        if ($res.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) { break }
        [void]$sb.Append([System.Text.Encoding]::UTF8.GetString($buf, 0, $res.Count))
        if (-not $res.EndOfMessage) { continue }
        break
    }
    $ws.CloseAsync([System.Net.WebSockets.WebSocketCloseStatus]::NormalClosure, '', $ct).Wait()

    $obj = $sb.ToString() | ConvertFrom-Json
    if (-not $obj.result.data) { throw "no screenshot data: $($sb.ToString().Substring(0,200))" }
    [System.IO.File]::WriteAllBytes($OutPath, [System.Convert]::FromBase64String($obj.result.data))
    Write-Host "saved $OutPath"
}

function Invoke-Cdp {
    param(
        [Parameter(Mandatory)] [string]$Js,
        [int]$Port = $script:CdpPort
    )
    $page = Get-CdpPage -Port $Port
    $ws = [System.Net.WebSockets.ClientWebSocket]::new()
    $ct = [System.Threading.CancellationToken]::None
    $ws.ConnectAsync([Uri]$page.webSocketDebuggerUrl, $ct).Wait()

    $send = {
        param($msg)
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($msg)
        $seg = [ArraySegment[byte]]::new($bytes)
        $ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $ct).Wait()
    }
    $recv = {
        $buf = New-Object byte[] 4MB
        $sb = [System.Text.StringBuilder]::new()
        while ($true) {
            if ($ws.State -ne 'Open') { throw 'the page closed the connection' }
            $seg = [ArraySegment[byte]]::new($buf)
            $res = $ws.ReceiveAsync($seg, $ct).Result
            if ($res.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) { break }
            [void]$sb.Append([System.Text.Encoding]::UTF8.GetString($buf, 0, $res.Count))
            if (-not $res.EndOfMessage) { continue }
            break
        }
        return $sb.ToString()
    }

    $srcJson = $Js | ConvertTo-Json
    $expr = @"
(function(){
  var src = $srcJson;
  try {
    var r = eval(src);
    if (r && typeof r.then === 'function') {
      return r.then(function(v){ return {ok:true, value: v}; },
                      function(e){ return {ok:false, error: String(e && e.stack || e)}; });
    }
    return {ok:true, value: r};
  } catch(e) { return {ok:false, error: String(e && e.stack || e)}; }
})()
"@

    & $send (@{ id = 1; method = 'Runtime.evaluate'; params = @{ expression = $expr; returnByValue = $true; awaitPromise = $true } } | ConvertTo-Json -Depth 6 -Compress)
    while ($true) {
        $raw = & $recv
        $obj = $raw | ConvertFrom-Json
        if ($obj.id -eq 1) {
            $ws.CloseAsync([System.Net.WebSockets.WebSocketCloseStatus]::NormalClosure, '', $ct).Wait()
            if ($obj.result.exceptionDetails) {
                return [PSCustomObject]@{ ok = $false; error = ($obj.result.exceptionDetails | ConvertTo-Json -Depth 8 -Compress) }
            }
            return $obj.result.result.value
        }
    }
}