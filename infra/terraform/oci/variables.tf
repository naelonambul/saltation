variable "config_file_profile" {
  type    = string
  default = "DEFAULT"
}

variable "region" {
  type = string
}

variable "compartment_id" {
  type = string
}

variable "availability_domain" {
  type = string
}

variable "image_id" {
  type = string
}

variable "public_dns_label" {
  type = string
}

variable "private_dns_label" {
  type = string
}

variable "ssh_port" {
  type = number

  validation {
    condition     = var.ssh_port >= 1 && var.ssh_port <= 65535 && floor(var.ssh_port) == var.ssh_port
    error_message = "Enter the existing public subnet SSH port (1–65535)."
  }
}

variable "nat_gateway_name" {
  type = string
}

variable "service_id" {
  type = string
}

variable "service_cidr" {
  type = string
}
