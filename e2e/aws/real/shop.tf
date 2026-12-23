terraform {
  required_providers {
    aws = { source = "hashicorp/aws" }
  }
}
provider "aws" {
  region = "@REGION@"
  # kermanich marks what it manages. Without this Terraform wants to remove the marks when it has the things again.
  ignore_tags { key_prefixes = ["kermanich:"] }
}
# ---- everything below changes hands
resource "aws_vpc" "main" {
  cidr_block = "10.91.0.0/16"
  tags       = { Name = "@RUN@" }
}
resource "aws_subnet" "all" {
  for_each   = { a = "10.91.0.0/24", b = "10.91.1.0/24" }
  vpc_id     = aws_vpc.main.id
  cidr_block = each.value
}
resource "aws_security_group" "web" {
  name        = "@RUN@-web"
  description = "web"
  vpc_id      = aws_vpc.main.id
}
resource "aws_s3_bucket" "media" {
  bucket = "@RUN@-media"
}
resource "aws_s3_bucket_versioning" "media" {
  bucket = aws_s3_bucket.media.bucket
  versioning_configuration { status = "Enabled" }
}
resource "aws_cloudwatch_log_group" "shop" {
  name              = "/@RUN@/tf"
  retention_in_days = 7
}
resource "aws_sqs_queue" "orders" {
  name = "@RUN@-orders"
}
