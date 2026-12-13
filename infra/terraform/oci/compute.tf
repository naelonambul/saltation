resource "oci_core_instance" "main" {
  compartment_id      = var.compartment_id
  availability_domain = var.availability_domain
  display_name        = "instance"
  shape               = "VM.Standard.A1.Flex"

  shape_config {
    ocpus         = 4
    memory_in_gbs = 24
  }

  source_details {
    source_type             = "image"
    source_id               = var.image_id
    boot_volume_size_in_gbs = 50
  }

  create_vnic_details {
    subnet_id                 = oci_core_subnet.public.id
    assign_public_ip          = true
    assign_private_dns_record = false
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [source_details, metadata, shape_config, create_vnic_details, display_name]
  }
}

resource "oci_core_volume" "data" {
  compartment_id      = var.compartment_id
  availability_domain = var.availability_domain
  display_name        = "ext_1"
  size_in_gbs         = 150
  vpus_per_gb         = 10
  # The existing backup policy assignment is managed separately in OCI.

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [display_name, source_details]
  }
}

resource "oci_core_volume_attachment" "data" {
  instance_id     = oci_core_instance.main.id
  volume_id       = oci_core_volume.data.id
  attachment_type = "iscsi"
  device          = "/dev/oracleoci/oraclevdb"
  is_read_only    = false
  is_shareable    = false

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [display_name, device]
  }
}
