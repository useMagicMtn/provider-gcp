<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo-light.svg" alt="MagicMtn logo" width="180" height="180">
  </picture>
</p>

# Provider for Google Cloud

Use Google Cloud for chat, function tools, and isolated GKE microVM sandboxes in MagicMtn.

## Install

Install the provider package on your MagicMtn host:

```sh
magic provider install --file ./google-provider.tar.gz
```

## Configure

With your MagicMtn server running, configure a project using the host's Google workload identity:

```sh
magic provider configure google --option project=your-project-id
magic provider verify google
```

The inference location defaults to `global`. Set a different location with `--option location=us-central1`.

To use a Google credential JSON file, configure it through the credential broker:

```sh
magic provider configure google \
  --secret-file ./google-credentials.json \
  --option project=your-project-id
```

MagicMtn saves the credentials and supplies them to the provider. Tokens refresh automatically and stay outside agent sandboxes.

For an existing GKE microVM cluster, add its settings:

```sh
magic provider configure google \
  --option project=your-project-id \
  --option gke_location=us-central1 \
  --option gke_cluster=your-cluster
```

See [USAGE.md](USAGE.md) for local ADC login, permissions, and GKE prerequisites.

## Use

Select provider `google` and a publisher-qualified model name such as `google/YOUR_MODEL_ID` for chat and function tools. For sandboxes, use an existing GKE microVM cluster and an immutable container image.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for source builds, tests, library integration, and packaging.
