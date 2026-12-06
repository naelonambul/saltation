-- Saltation Snort 3 passive NIDS configuration (OCI ARM64 / Docker Compose)
-- Passive detection only (IPS/inline blocking is disabled).
-- Sensitive HTTP URIs/headers/payloads are excluded from output fields.

HOME_NET = 'any'
EXTERNAL_NET = 'any'

daq = {
  modules = {
    {
      name = 'afpacket',
      mode = 'passive',
    }
  }
}

stream = {}
stream_tcp = {}
stream_udp = {}
stream_icmp = {}
http_inspect = {}

wizard = {
  hexes = {},
  spells = {
    { service = 'http', to_server = { 'GET ', 'POST ', 'HEAD ', 'PUT ', 'DELETE ', 'PATCH ', 'OPTIONS ' } }
  }
}

ips = {
  enable_builtin_rules = false,
  rules = [[
    include /etc/snort/rules/local.rules
  ]]
}

alert_json = {
  file = true,
  limit = 100,
  fields = 'timestamp proto src_addr src_port dst_addr dst_port gid sid rev msg action service'
}

file_connector = {
  {
    connector = 'extractor_file',
    name = 'extractor_conn.json',
    direction = 'transmit',
    text_format = true,
  }
}

extractor = {
  formatting = 'json',
  connector = 'extractor_file',
  time = 'unix_s',
  protocols = {
    {
      service = 'conn',
      on_events = 'eof',
      fields = 'ts uid id.orig_h id.orig_p id.resp_h id.resp_p proto service duration orig_bytes resp_bytes conn_state',
    }
  }
}
