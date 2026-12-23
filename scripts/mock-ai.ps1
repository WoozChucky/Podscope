# Mock AI server for testing the Ask AI drawer without a real key.
# Listens on http://127.0.0.1:8787/ :
#   GET  /v1/models            -> model list (ping; both providers)
#   POST /v1/chat/completions  -> OpenAI-compatible SSE stream
#   POST /v1/messages          -> Anthropic SSE stream
# Behaviour: first turn streams a tool_call (list_resources pods limit 5);
# once the conversation contains a tool result it streams a text reply.
# Requests are appended to $env:TEMP\mock-ai.log for inspection.

$ErrorActionPreference = "Stop"
$script:Log = Join-Path $env:TEMP "mock-ai.log"

$listener = [System.Net.HttpListener]::new()
$listener.Prefixes.Add("http://127.0.0.1:8787/")
$listener.Start()
Write-Host "mock-ai listening on http://127.0.0.1:8787/"

function Send-Chunks {
    param($Resp, [string[]]$Chunks)
    $stream = $Resp.OutputStream
    foreach ($c in $Chunks) {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($c)
        Add-Content $script:Log ("CHUNK first-bytes: " + (($bytes[0..([Math]::Min(7, $bytes.Length-1))] | ForEach-Object { $_.ToString("x2") }) -join " ") + " len=" + $bytes.Length)
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush()
        Start-Sleep -Milliseconds 120
    }
}

while ($listener.IsListening) {
    $ctx = $listener.GetContext()
    $req = $ctx.Request
    $resp = $ctx.Response
    $path = $req.Url.AbsolutePath

    try {
        if ($req.HttpMethod -eq "GET" -and $path -eq "/v1/models") {
            Add-Content $script:Log "GET /v1/models"
            $body = '{"data":[{"id":"mock-model","object":"model"}]}'
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($body)
            $resp.ContentType = "application/json"
            $resp.ContentLength64 = $bytes.Length
            $resp.OutputStream.Write($bytes, 0, $bytes.Length)
            $resp.Close()
            continue
        }

        if ($req.HttpMethod -eq "POST" -and $path -eq "/v1/chat/completions") {
            $reader = [System.IO.StreamReader]::new($req.InputStream)
            $raw = $reader.ReadToEnd()
            $parsed = $raw | ConvertFrom-Json
            $nMsgs = @($parsed.messages).Count
            $hasTool = $false
            foreach ($m in $parsed.messages) {
                if ($m.role -eq "tool") { $hasTool = $true }
            }
            $nTools = 0
            if ($parsed.tools) { $nTools = @($parsed.tools).Count }
            Add-Content $script:Log "POST /v1/chat/completions msgs=$nMsgs tools=$nTools hasToolResult=$hasTool"

            $resp.ContentType = "text/event-stream"
            $resp.Headers.Add("Cache-Control", "no-cache")

            if ($hasTool) {
                # Final text turn, streamed word by word.
                $words = @("Mock","analysis","complete.","The","cluster","looks","healthy:","all","pods","are","Running.")
                $chunks = @()
                foreach ($w in $words) {
                    $delta = @{ choices = @(@{ index = 0; delta = @{ content = "$w " } }) }
                    $chunks += "data: " + ($delta | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                }
                $chunks += "data: [DONE]`n`n"
                Send-Chunks $resp $chunks
            }
            else {
                # Tool-call turn: list_resources {kind: pods, limit: 5}.
                # NOTE: build with += — an @() literal of "a" + x + "b" elements
                # collapses to ONE string (the comma binds tighter than +).
                $chunks = @()
                $tc1 = @{
                    choices = @(@{
                        index = 0
                        delta = @{
                            tool_calls = @(@{
                                index    = 0
                                id       = "call_mock1"
                                type     = "function"
                                function = @{ name = "list_resources"; arguments = "" }
                            })
                        }
                    })
                }
                $tc2 = @{
                    choices = @(@{
                        index = 0
                        delta = @{
                            tool_calls = @(@{
                                index    = 0
                                function = @{ arguments = '{"kind":"pods","limit":5}' }
                            })
                        }
                    })
                }
                $fin = @{
                    choices = @(@{ index = 0; delta = @{}; finish_reason = "tool_calls" })
                }
                $chunks += "data: " + ($tc1 | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + ($tc2 | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + ($fin | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: [DONE]`n`n"
                Send-Chunks $resp $chunks
            }
            $resp.Close()
            continue
        }

        if ($req.HttpMethod -eq "POST" -and $path -eq "/v1/messages") {
            $reader = [System.IO.StreamReader]::new($req.InputStream)
            $raw = $reader.ReadToEnd()
            $parsed = $raw | ConvertFrom-Json
            $nMsgs = @($parsed.messages).Count
            # Anthropic tool results arrive as user messages whose content is
            # an array of blocks with type=tool_result.
            $hasTool = $false
            foreach ($m in $parsed.messages) {
                if ($m.content -is [Array]) {
                    foreach ($b in $m.content) {
                        if ($b.type -eq "tool_result") { $hasTool = $true }
                    }
                }
            }
            # A tool result in the last message continues a turn, and the real API
            # then wants the thinking of that turn back unchanged. Earlier turns
            # may leave it out.
            $last = @($parsed.messages)[-1]
            $continues = $last.content -is [Array] -and @($last.content | Where-Object type -eq "tool_result").Count -gt 0
            if ($continues) {
                $thinking = @(@($parsed.messages)[-2].content | Where-Object type -eq "thinking")
                if ($thinking.Count -ne 1 -or $thinking[0].signature -ne "mock-signature") {
                    Add-Content $script:Log "POST /v1/messages 400: thinking block missing"
                    $bytes = [System.Text.Encoding]::UTF8.GetBytes('{"type":"error","error":{"type":"invalid_request_error","message":"thinking block missing"}}')
                    $resp.StatusCode = 400
                    $resp.OutputStream.Write($bytes, 0, $bytes.Length)
                    $resp.Close()
                    continue
                }
            }
            $nTools = 0
            if ($parsed.tools) { $nTools = @($parsed.tools).Count }
            Add-Content $script:Log "POST /v1/messages msgs=$nMsgs tools=$nTools hasToolResult=$hasTool system=$($null -ne $parsed.system)"

            $resp.ContentType = "text/event-stream"
            $resp.Headers.Add("Cache-Control", "no-cache")

            # NOTE: build chunks with += (see the OpenAI branch note above).
            $chunks = @()
            if (-not $hasTool) {
                # Tool-use turn: list_resources {kind: pods, limit: 5}.
                $chunks += "data: " + (@{ type = "message_start"; message = @{ id = "msg_mock"; type = "message"; role = "assistant"; content = @(); model = "mock-model"; stop_reason = $null } } | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_start"; index = 0; content_block = @{ type = "thinking"; thinking = ""; signature = "" } } | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_delta"; index = 0; delta = @{ type = "signature_delta"; signature = "mock-signature" } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_stop"; index = 0 } | ConvertTo-Json -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_start"; index = 1; content_block = @{ type = "tool_use"; id = "toolu_mock1"; name = "list_resources"; input = @{} } } | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_delta"; index = 1; delta = @{ type = "input_json_delta"; partial_json = '{"kind":"pods","' } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_delta"; index = 1; delta = @{ type = "input_json_delta"; partial_json = 'limit":5}' } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_stop"; index = 1 } | ConvertTo-Json -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "message_delta"; delta = @{ stop_reason = "tool_use" }; usage = @{ output_tokens = 20 } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "message_stop" } | ConvertTo-Json -Compress) + "`n`n"
            }
            else {
                # Final text turn, streamed word by word.
                $chunks += "data: " + (@{ type = "message_start"; message = @{ id = "msg_mock"; type = "message"; role = "assistant"; content = @(); model = "mock-model"; stop_reason = $null } } | ConvertTo-Json -Depth 10 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "content_block_start"; index = 0; content_block = @{ type = "text"; text = "" } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $words = @("Anthropic","mock","reply:","cluster","healthy.")
                foreach ($w in $words) {
                    $chunks += "data: " + (@{ type = "content_block_delta"; index = 0; delta = @{ type = "text_delta"; text = "$w " } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                }
                $chunks += "data: " + (@{ type = "content_block_stop"; index = 0 } | ConvertTo-Json -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "message_delta"; delta = @{ stop_reason = "end_turn" }; usage = @{ output_tokens = 12 } } | ConvertTo-Json -Depth 8 -Compress) + "`n`n"
                $chunks += "data: " + (@{ type = "message_stop" } | ConvertTo-Json -Compress) + "`n`n"
            }
            Send-Chunks $resp $chunks
            $resp.Close()
            continue
        }

        $resp.StatusCode = 404
        $resp.Close()
    }
    catch {
        Add-Content $script:Log "ERROR: $_"
        try { $resp.Close() } catch {}
    }
}