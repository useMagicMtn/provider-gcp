# Security policy

The provider runs as trusted software on your MagicMtn host. It uses the Google credentials and project access you grant it to send inference requests and manage sandbox Jobs in an existing GKE cluster. Keep host credentials and configuration accessible only to trusted administrators, and grant the permissions needed for your selected features.

Credentials remain on the host and are excluded from sandbox configuration and provider diagnostics. Inference uses Google's HTTPS endpoints. Requests, sandbox creation, and command execution are never automatically replayed after a failure; check the reported state before submitting the work again.

GKE sandboxes require the microVM RuntimeClass, a dedicated namespace, and the supplied network policy. Sandboxes receive no Kubernetes service-account token or Google credentials. Sandbox workloads can reach public IPv4 destinations. Cluster administrators, node configuration, and other software on the provider host remain part of the trust boundary. See the [usage guide](USAGE.md#gke-microvm-sandboxes) for setup and permissions.

## Report a vulnerability

Use [GitHub's private vulnerability reporting form](https://github.com/useMagicMtn/provider-gcp/security/advisories/new), or email [rodrigo@magicmtn.ai](mailto:rodrigo@magicmtn.ai) if the form is unavailable. Include the provider version or commit, affected platform, impact, and reproduction steps. Remove credentials, prompts, and account data from your report. Share security reports privately before opening a public issue.
