{{/*
The Secret the settings that must stay out of the manifests come from: the
one named in `existingSecret`, or the one the chart writes from `secretEnv`.
*/}}
{{- define "storefront.secretName" -}}
{{- if .Values.existingSecret -}}
{{- .Values.existingSecret -}}
{{- else -}}
{{- .Release.Name }}-env
{{- end -}}
{{- end -}}

{{/*
What the server and `migrate` both mount and read.
*/}}
{{- define "storefront.volumeMounts" -}}
- name: data
  mountPath: /var/lib/storefront
{{- end -}}
