<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo-light.svg" alt="MagicMtn logo" width="180" height="180">
  </picture>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/useMagicMtn/provider-gcp" alt="Apache 2.0 license"></a>
  <a href="https://app.codecov.io/gh/useMagicMtn/provider-gcp"><img src="https://codecov.io/gh/useMagicMtn/provider-gcp/branch/main/graph/badge.svg" alt="Code coverage"></a>
</p>

# Provider for Google Cloud

Use Google Cloud for chat, function tools, and isolated GKE microVM sandboxes in MagicMtn.

## Install

With MagicMtn CLI 1.5.0 or later, install the provider from the [MagicMtn Registry](https://magicmtn.ai/registry/gcp) on your MagicMtn host. Use `magic update` to upgrade an existing CLI installation.

```sh
magic provider install gcp
```

## Configure

Start your standalone MagicMtn server with `magic server start`. In another terminal, configure a Google Cloud project using the host's workload identity:

```sh
magic provider configure gcp --option project=your-project-id
magic provider verify gcp
```

The inference location defaults to `global`. Set a different location with `--option location=us-central1`.

To use a Google credential JSON file, configure it through the credential broker:

```sh
magic provider configure gcp \
  --secret-file ./google-credentials.json \
  --option project=your-project-id
```

MagicMtn saves the credentials and supplies them to the provider. Tokens refresh automatically and stay outside agent sandboxes.

For an existing GKE microVM cluster, add its settings:

```sh
magic provider configure gcp \
  --option project=your-project-id \
  --option gke_location=us-central1 \
  --option gke_cluster=your-cluster
```

See [USAGE.md](USAGE.md) for local ADC login, permissions, and GKE prerequisites. Packages support Apple Silicon macOS and x86-64 or ARM64 Linux with glibc 2.39 or later and system CA certificates. Google Cloud usage is billed to your project.

## Use

Select provider `gcp` and a publisher-qualified model name such as `google/YOUR_MODEL_ID` for chat and function tools. For sandboxes, use an existing GKE microVM cluster and an immutable container image.

## Computer offerings

GKE microVM sandboxes support these Linux configurations on your configured cluster.

| vCPU | RAM   | Disk budget |
| ---- | ----- | ----------- |
| 1    | 1 GiB | 5–100 GiB   |
| 2    | 4 GiB | 5–100 GiB   |
| 2    | 8 GiB | 5–100 GiB   |
| 4    | 8 GiB | 5–100 GiB   |

MagicMtn selects within its 100 GiB disk ceiling. The selected CPU, RAM, and ephemeral disk budget become Kubernetes resource requests and limits. Scheduling depends on your microVM node capacity and namespace quotas. Disk usage includes writable container files and logs; exceeding the budget can cause eviction.

With the standalone server running and the GKE settings configured, prepare Canonical and create a computer:

```sh
magic images prepare canonical --provider gcp
sandbox_id=$(magic computer new --provider gcp --image canonical --vcpu 2 --ram 4 --disk 20)
magic computer exec "$sandbox_id" -- /bin/echo hello
magic computer terminate "$sandbox_id" --yes
```

Omit the resource flags to request Linux, 1 vCPU, 1 GiB RAM, and a 10 GiB disk budget. See [USAGE.md](USAGE.md#gke-microvm-sandboxes) for cluster and image requirements.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for source builds, tests, library integration, and packaging.

Report bugs and feature requests in [GitHub issues](https://github.com/useMagicMtn/provider-gcp/issues). For vulnerabilities, follow the [security policy](SECURITY.md).

## License

Licensed under the [Apache License 2.0](LICENSE).
