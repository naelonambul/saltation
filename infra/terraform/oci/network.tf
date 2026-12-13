resource "oci_core_vcn" "main" {
  compartment_id = var.compartment_id
  cidr_blocks    = ["10.0.0.0/16"]
  display_name   = "vnc"
  dns_label      = "vnc"

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name, dns_label]
  }
}

resource "oci_core_internet_gateway" "main" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "인터넷 게이트웨이-vnc"
  enabled        = true

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_nat_gateway" "main" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = var.nat_gateway_name
  block_traffic  = false

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_service_gateway" "main" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "서비스 게이트웨이-vnc"

  services {
    service_id = var.service_id
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_route_table" "default" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "default route table for vnc"

  route_rules {
    destination       = "0.0.0.0/0"
    destination_type  = "CIDR_BLOCK"
    network_entity_id = oci_core_internet_gateway.main.id
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_security_list" "default" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "Default Security List for vnc"

  egress_security_rules {
    protocol    = "all"
    destination = "0.0.0.0/0"
  }

  ingress_security_rules {
    protocol = "1"
    source   = "10.0.0.0/16"
    icmp_options {
      type = 3
      code = -1
    }
  }

  ingress_security_rules {
    protocol = "1"
    source   = "0.0.0.0/0"
    icmp_options {
      type = 3
      code = 4
    }
  }

  ingress_security_rules {
    description = "ssh"
    protocol    = "6"
    source      = "0.0.0.0/0"
    tcp_options {
      min = var.ssh_port
      max = var.ssh_port
    }
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_subnet" "public" {
  compartment_id             = var.compartment_id
  vcn_id                     = oci_core_vcn.main.id
  display_name               = "공용 서브넷-vnc"
  cidr_block                 = "10.0.0.0/24"
  dns_label                  = var.public_dns_label
  prohibit_public_ip_on_vnic = false
  route_table_id             = oci_core_route_table.default.id
  security_list_ids          = [oci_core_security_list.default.id]

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name, dns_label]
  }
}

resource "oci_core_route_table" "private" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "전용 서브넷-vnc의 경로 테이블"

  route_rules {
    destination       = "0.0.0.0/0"
    destination_type  = "CIDR_BLOCK"
    network_entity_id = oci_core_nat_gateway.main.id
  }

  route_rules {
    destination       = var.service_cidr
    destination_type  = "SERVICE_CIDR_BLOCK"
    network_entity_id = oci_core_service_gateway.main.id
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_security_list" "private" {
  compartment_id = var.compartment_id
  vcn_id         = oci_core_vcn.main.id
  display_name   = "전용 서브넷-vnc의 보안 목록"

  egress_security_rules {
    protocol    = "all"
    destination = "0.0.0.0/0"
  }

  ingress_security_rules {
    protocol = "1"
    source   = "10.0.0.0/16"
    icmp_options {
      type = 3
      code = -1
    }
  }

  ingress_security_rules {
    protocol = "1"
    source   = "0.0.0.0/0"
    icmp_options {
      type = 3
      code = 4
    }
  }

  ingress_security_rules {
    protocol = "6"
    source   = "10.0.0.0/16"
    tcp_options {
      min = 22
      max = 22
    }
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name]
  }
}

resource "oci_core_subnet" "private" {
  compartment_id             = var.compartment_id
  vcn_id                     = oci_core_vcn.main.id
  display_name               = "전용 서브넷-vnc"
  cidr_block                 = "10.0.1.0/24"
  dns_label                  = var.private_dns_label
  prohibit_public_ip_on_vnic = true
  route_table_id             = oci_core_route_table.private.id
  security_list_ids          = [oci_core_security_list.private.id]

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [defined_tags, freeform_tags, display_name, dns_label]
  }
}
