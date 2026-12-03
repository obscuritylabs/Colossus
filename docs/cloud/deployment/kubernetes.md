---
title: Install with Helm
description: Install a release-matched Colossus Control Plane and verify your first sign-in.
audience: operator
type: how-to
icon: lucide/package
---

# Install with Helm

Start with a published chart release and its matching server and documentation
images. The chart includes its PostgreSQL dependency; installation needs no chart
dependency download.

## Prepare the cluster

Have these available before installation:

- Kubernetes 1.34+, Helm 3.19+, and three schedulable availability zones for the
  default topology spread.
- A default or explicitly selected persistent StorageClass.
- A resource metrics API if CPU autoscaling is enabled.
- Separate browser and connector DNS names.
- An installed routing controller and a browser HTTPS certificate.
- A CNI that enforces NetworkPolicy.

The default ingress-nginx controller must enable `--enable-ssl-passthrough`.
For Istio, Gateway API, OpenShift, or fewer zones, apply the
[configuration choices](configuration.md) before installing.
For an EKS Auto Mode cluster with a shared ALB, use the
[split routing example](#use-an-existing-eks-auto-mode-alb).

## Set your hostnames and certificates

Create `deployment-values.yaml`:

```yaml
browserHost: colossus.example.com
connectorHost: runtimes.colossus.example.com
routing:
  mode: ingress-nginx
  browserTlsSecret: colossus-browser-tls
# Set this if your cluster has no suitable default StorageClass.
# postgres:
#   persistence:
#     storageClass: your-storage-class
```

Point both names at the routing controller. Create the namespace and browser
certificate Secret from protected certificate files:

```sh
kubectl create namespace colossus
kubectl -n colossus create secret tls colossus-browser-tls \
  --cert=/secure/cloud/browser.pem --key=/secure/cloud/browser-key.pem
```

The chart creates a separate connector CA and server identity. Connector TLS must
pass through the gateway intact; it does not use the browser certificate.

## Install the release

Replace `X.Y.Z` with a published chart version. Wait for its server, documentation,
and chart publishers to finish before using it.

```sh
helm upgrade --install colossus-control-plane \
  oci://ghcr.io/obscuritylabs/colossus-control-plane-chart \
  --version X.Y.Z --namespace colossus \
  -f deployment-values.yaml
kubectl -n colossus rollout status deployment/colossus-control-plane
kubectl -n colossus rollout status deployment/colossus-control-plane-docs
```

The bundled database uses plaintext transport to its exact same-namespace Service
hostname. This is an operator-selected network trust boundary. Use the
[external database option](configuration.md#use-an-external-database) for verified TLS.

On a fresh volume, the server can wait up to two minutes for bundled PostgreSQL to
accept connections before it runs migrations. If that wait expires, inspect the
PostgreSQL pod, PVC, Service endpoints, and NetworkPolicy. A database connection or
configuration error calls for checking the connection settings and Secret reference.
A migration error calls for checking the database role's schema permissions and
retained migration history.

## Sign in and check the installation

Read the initial password privately from Secret `colossus-control-plane-state`,
key `bootstrap-password`. Sign in at your browser hostname as `admin`.
There is no default password or public registration.

1. Create a project and grant your users [project access](../administration.md).
2. Open `/docs/` and try documentation search.
3. [Connect a runtime](../connect-runtimes.md), then start a short conversation.
4. [Back up identities and database state](operations.md) before accepting real work.

If pods stay pending, check zone eligibility and storage first. If sign-in or
enrollment fails, check DNS, browser HTTPS, and connector TLS passthrough.

## Use an existing EKS Auto Mode ALB

Use this setup when browsers reach an existing VPN-restricted ALB and runtimes
reach the connector from inside the cluster. The ALB terminates browser HTTPS.
A private Service forwards the connector's TLS session, including its client
certificate, directly to the Control Plane.

Confirm that the shared IngressClass selects the EKS Auto Mode controller
(`eks.amazonaws.com/alb`). Its `IngressClassParams` must admit the release namespace
via `namespaceSelector`, select the existing ALB with `group.name`, and use IP targets for
the ClusterIP backends. Check that the HTTPS listener has an ACM certificate for
the browser hostname and retains the platform's VPN CIDR or prefix-list controls.
Point the browser hostname at the shared ALB. See the
[EKS Auto Mode IngressClass guide](https://docs.aws.amazon.com/eks/latest/userguide/auto-configure-alb.html).

Save these values as `eks-values.yaml`. The example uses two schedulable zones and
two replicas for each application. Check the zones with
`kubectl get nodes -L topology.kubernetes.io/zone` and adjust the replica counts and
`topologySpread.minDomains` to match the eligible nodes. Replace `ebs-auto-gp3`
with your cluster's StorageClass for the bundled PostgreSQL PVC. On Auto Mode
nodes, use an [EKS Auto Mode EBS class](https://docs.aws.amazon.com/eks/latest/userguide/create-storage-class.html)
with the `ebs.csi.eks.amazonaws.com` provisioner. Enable the HPA after
`kubectl top pods -n colossus` confirms that the resource metrics API returns data
for the running pods. Set the connector hostname before installing so the
generated leaf certificate includes the Service DNS name. Use your cluster DNS
suffix if it differs from `cluster.local`.

```yaml
browserHost: colossus.example.com
connectorHost: colossus-connector.colossus.svc.cluster.local
routing:
  mode: none
autoscaling:
  enabled: false
replicaCount: 2
documentation:
  replicaCount: 2
topologySpread:
  minDomains: 2
postgres:
  persistence:
    storageClass: ebs-auto-gp3
```

Use the [release install command](#install-the-release) with `-f eks-values.yaml`,
the release name `colossus-control-plane`, and a namespace named `colossus`
that meets the IngressClass selector. Save the following manifests as
`eks-routing.yaml`, substitute your actual IngressClass and browser hostname,
and run `kubectl apply -f eks-routing.yaml`.

```yaml
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: colossus-browser
  namespace: colossus
  annotations:
    alb.ingress.kubernetes.io/listen-ports: '[{"HTTPS":443}]'
    alb.ingress.kubernetes.io/backend-protocol: HTTP
    alb.ingress.kubernetes.io/healthcheck-path: /health/live
spec:
  ingressClassName: shared-vpn-alb
  rules:
    - host: colossus.example.com
      http:
        paths:
          - path: /docs
            pathType: Prefix
            backend:
              service:
                name: colossus-control-plane-docs
                port:
                  number: 8080
          - path: /
            pathType: Prefix
            backend:
              service:
                name: colossus-control-plane
                port:
                  number: 8080
---
apiVersion: v1
kind: Service
metadata:
  name: colossus-connector
  namespace: colossus
spec:
  type: ClusterIP
  selector:
    app.kubernetes.io/name: colossus-control-plane
    app.kubernetes.io/instance: colossus-control-plane
    app.kubernetes.io/component: server
  ports:
    - name: tls-connector
      port: 443
      targetPort: tls-connector
```

The connector advertises HTTPS on port 443. The Service maps that port to the
server pods' `tls-connector` port (8443). Keep connector DNS and traffic within
the cluster.

### Check browser and documentation targets

On the ALB's HTTPS listener, find the target groups for the browser hostname's
`/` and `/docs` rules. Confirm that both groups use HTTP `/health/live` on their
targets. After both Deployments roll out, check target health with the AWS CLI.
Each group should report healthy targets.

```sh
aws elbv2 describe-target-health --target-group-arn "$BROWSER_TARGET_GROUP_ARN"
aws elbv2 describe-target-health --target-group-arn "$DOCS_TARGET_GROUP_ARN"
```

Run these requests from the VPN. The browser route should report database-backed
readiness and the docs route should serve the documentation.

```sh
curl --fail https://colossus.example.com/health/ready
curl --fail --output /dev/null https://colossus.example.com/docs/
```

### Check connector TLS

As an authorized namespace operator, save the public CA certificate to
`connector-ca.pem`.

```sh
kubectl -n colossus get secret colossus-control-plane-tls \
  -o jsonpath='{.data.ca\.pem}' | base64 --decode > connector-ca.pem
```

Copy that PEM to a diagnostic shell inside the cluster. Use it to probe TLS 1.3
and HTTP/2 ALPN at the advertised DNS name.

```sh
CONNECTOR_HOST=colossus-connector.colossus.svc.cluster.local
timeout 10s openssl s_client -connect "$CONNECTOR_HOST:443" \
  -servername "$CONNECTOR_HOST" -verify_hostname "$CONNECTOR_HOST" \
  -verify_return_error -CAfile connector-ca.pem -tls1_3 -alpn h2 -ign_eof \
  < /dev/null
```

Expect certificate verification to succeed and OpenSSL to report `ALPN protocol: h2`
before the server rejects the client with a TLS `certificate required` alert.
Then [enroll and connect a runtime](../connect-runtimes.md) inside the cluster.
The runtime needs access to the browser HTTPS origin for `/api/enroll` under the
existing ALB access policy.
Confirm that its authenticated connection appears online in the browser.

## Replace a Kustomize installation

Follow the chart's
[migration instructions](https://github.com/obscuritylabs/Colossus/tree/main/deploy/control-plane/chart#replace-a-kustomize-installation).
Retain the database, namespace, connector identities, auth key, and existing Secrets.
Deployment selectors differ, so plan a controlled cutover. Deleting the old
Kustomization wholesale can also delete its namespace.
