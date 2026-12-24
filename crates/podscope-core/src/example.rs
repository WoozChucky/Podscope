//! A short manifest for each kind, to start a new object from.

use kube::core::GroupVersionKind;

pub const HINT: &str = "Paste a manifest, or start from an example.";
pub const INSERT: &str = "Insert Example";

/// An example for an object of this kind. It has no name yet, so that it cannot
/// be created by accident.
pub fn manifest(kind: &GroupVersionKind, namespace: Option<&str>) -> String {
    let version = match kind.group.as_str() {
        "" => kind.version.clone(),
        group => format!("{group}/{}", kind.version),
    };
    let mut text = format!(
        "apiVersion: {version}\nkind: {}\nmetadata:\n  name:\n",
        kind.kind
    );
    if let Some(namespace) = namespace {
        text += &format!("  namespace: {namespace}\n");
    }
    text + rest(&kind.group, &kind.kind)
}

fn rest(group: &str, kind: &str) -> &'static str {
    match (group, kind) {
        ("", "Pod") => {
            "spec:
  containers:
    - name: app
      image: nginx:1.29
      ports:
        - containerPort: 80
"
        }
        ("apps", "Deployment") => {
            "spec:
  replicas: 1
  selector:
    matchLabels:
      app: example
  template:
    metadata:
      labels:
        app: example
    spec:
      containers:
        - name: app
          image: nginx:1.29
          ports:
            - containerPort: 80
"
        }
        ("apps", "StatefulSet") => {
            "spec:
  replicas: 1
  serviceName: example
  selector:
    matchLabels:
      app: example
  template:
    metadata:
      labels:
        app: example
    spec:
      containers:
        - name: app
          image: nginx:1.29
"
        }
        ("apps", "DaemonSet" | "ReplicaSet") => {
            "spec:
  selector:
    matchLabels:
      app: example
  template:
    metadata:
      labels:
        app: example
    spec:
      containers:
        - name: app
          image: nginx:1.29
"
        }
        ("batch", "Job") => {
            "spec:
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: job
          image: busybox:1.37
          command: [\"sh\", \"-c\", \"echo hello\"]
"
        }
        ("batch", "CronJob") => {
            "spec:
  schedule: \"0 3 * * *\"
  jobTemplate:
    spec:
      template:
        spec:
          restartPolicy: Never
          containers:
            - name: job
              image: busybox:1.37
              command: [\"sh\", \"-c\", \"echo hello\"]
"
        }
        ("autoscaling", "HorizontalPodAutoscaler") => {
            "spec:
  scaleTargetRef:
    apiVersion: apps/v1
    kind: Deployment
    name: example
  minReplicas: 1
  maxReplicas: 3
  metrics:
    - type: Resource
      resource:
        name: cpu
        target:
          type: Utilization
          averageUtilization: 80
"
        }
        ("", "ConfigMap") => "data:\n  key: value\n",
        ("", "Secret") => "type: Opaque\nstringData:\n  key: value\n",
        ("", "Service") => {
            "spec:
  selector:
    app: example
  ports:
    - port: 80
      targetPort: 80
"
        }
        ("networking.k8s.io", "Ingress") => {
            "spec:
  rules:
    - host: example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: example
                port:
                  number: 80
"
        }
        ("", "PersistentVolumeClaim") => {
            "spec:
  accessModes:
    - ReadWriteOnce
  resources:
    requests:
      storage: 1Gi
"
        }
        ("", "Namespace" | "ServiceAccount") => "",
        _ => "# Add what this kind needs, such as its spec.\n",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn examples_can_be_read_and_need_a_name() {
        let kinds = [
            ("", "v1", "Pod"),
            ("apps", "v1", "Deployment"),
            ("apps", "v1", "StatefulSet"),
            ("apps", "v1", "DaemonSet"),
            ("batch", "v1", "Job"),
            ("batch", "v1", "CronJob"),
            ("autoscaling", "v2", "HorizontalPodAutoscaler"),
            ("", "v1", "ConfigMap"),
            ("", "v1", "Secret"),
            ("", "v1", "Service"),
            ("networking.k8s.io", "v1", "Ingress"),
            ("", "v1", "PersistentVolumeClaim"),
            ("example.com", "v1", "Widget"),
        ];
        for (group, version, kind) in kinds {
            let gvk = GroupVersionKind::gvk(group, version, kind);
            let text = manifest(&gvk, Some("shop"));
            let object: Value =
                serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert_eq!(object["kind"], kind);
            assert_eq!(object["metadata"]["namespace"], "shop");
            assert!(object["metadata"]["name"].is_null());
        }
        let pod = manifest(&GroupVersionKind::gvk("apps", "v1", "Deployment"), None);
        assert!(pod.starts_with("apiVersion: apps/v1\n") && !pod.contains("namespace"));
    }
}
