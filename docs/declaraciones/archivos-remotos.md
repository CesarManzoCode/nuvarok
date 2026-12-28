---
id: archivos-remotos
tipo: declaracion
capa: pieza
codigo: usuario/archivos-remotos
depende_de: [comun, biblioteca]
decisiones: [D-021, D-029, D-031, D-035]
errores: []
zonas_protegidas: []
---

# archivos-remotos

Un sistema de archivos que atiende otro proceso, por un canal: `servir` del lado que lo
tiene y `Cliente` (un `SistemaArchivos`) del lado que lo usa. [archivos](archivos.md) lo
monta con `origen::REMOTO`; lo usa [integracion](integracion.md) para las carpetas del
anfitrión.

## Qué hace y qué promete
- Cada operación es una llamada con plazo; si no contesta, la conexión se da por perdida y
  lo que siga falla al momento.
- Los datos de archivo viajan en trozos de 32 KiB.

## Dónde tener más cuidado
- Quien sirve y quien usa corren en procesos distintos: ninguna respuesta se da por buena sin
  comprobar su largo.

### Lo que falta
- Las llamadas van de a una.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
