---
id: ctl-red-usb-iphone
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/usb-iphone
depende_de: [red-usb, controlador, cripto]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-usb-iphone

## Qué hace y qué promete
Anclaje de iPhone y iPad. Toma la interfaz 0 de los productos `05ac:1290` a
`12bf`, pone la configuración que trae la red (`ff/fd/01`), empareja y mueve
tramas. Emparejar: usbmux (`mux.rs`), `lockdownd` (`lockdown.rs`), dos claves
RSA de 2048 (`rsa.rs`) y tres certificados (`cert.rs`); un intento en cada
consulta del enlace hasta que el usuario toca «Confiar». El diario y el estado
dicen qué espera.

## Se toca libremente
El texto de los avisos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El registro de emparejamiento es un secreto: no se escribe ni se muestra.
- Generar las claves tarda y ocurre dentro de la primera consulta del enlace.

## Pruebas
Ninguna automática; nada probado con un teléfono. La aritmética RSA y los
certificados tampoco se han verificado contra otra implementación: es lo primero
que conviene probar. Fuentes en [I-105](../investigacion/externa/I-105.md).

### Lo que falta
- El registro no se guarda (el módulo no tiene almacén): cada vez que arranca
  pide «Confiar» otra vez.
- Sin sesión TLS (`StartSession`): la red no la pide.
- Sin `Compartir Internet` activado no hay interfaz: el módulo lo dice y no
  arranca.
- Sin sumas, VLAN, filtros ni velocidad informada.
