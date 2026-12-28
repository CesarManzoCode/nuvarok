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

Lo aceptado se recuerda (2026-12-28, escrito, sin compilar ni probar): el
identificador del equipo y el `SystemBUID`, nada de las claves ni certificados,
atados al número de serie USB del teléfono. Los guarda [red](red.md). Con ellos
se pide `StartSession`, que no muestra nada en el teléfono; si contesta
`InvalidHostID`, `MissingHostID` o `InvalidPairRecord` se borran y se empareja de
nuevo. Lo guardado se espera 20 s (el disco puede montarse después). Sin número
de serie no se guarda nada. `super-sudo iphone olvidar` borra lo de todos; el que
esté enchufado no vuelve a emparejar hasta desenchufarlo.

## Se toca libremente
El texto de los avisos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El registro de emparejamiento es un secreto: no se muestra ni va al diario, y
  solo se escribe en el archivo de `red` que lee el sistema.
- Generar las claves tarda y ocurre dentro de la primera consulta del enlace.

## Pruebas
Ninguna automática; nada probado con un teléfono. La aritmética RSA y los
certificados tampoco se han verificado contra otra implementación: es lo primero
que conviene probar. Fuentes en [I-105](../investigacion/externa/I-105.md).

### Lo que falta
- Con lo guardado solo se comprueba la confianza: una sesión TLS pediría guardar
  también las claves y certificados.
- Sin sesión TLS: la red no la pide.
- Sin `Compartir Internet` activado no hay interfaz: el módulo lo dice y no
  arranca.
- Sin sumas, VLAN, filtros ni velocidad informada.
