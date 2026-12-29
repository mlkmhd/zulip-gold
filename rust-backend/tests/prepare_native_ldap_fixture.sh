#!/bin/bash
# Prepare an isolated directory and browser policy for the native sign-in fixture.
set -Eeuo pipefail
umask 077
scratch=${1:?Pass a new LDAP fixture directory}
url=${2:?Pass the LDAP fixture URL}
avatar=$(tr -d '\n' <"$(dirname "$0")/fixtures/ldap_avatar.jpeg.base64")
mkdir "$scratch"
mkdir "$scratch/data"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=Native LDAP fixture authority' \
    -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign' \
    -keyout "$scratch/ca-key.pem" -out "$scratch/ca.pem" >/dev/null 2>&1
openssl req -nodes -newkey rsa:2048 -subj '/CN=localhost' \
    -keyout "$scratch/server-key.pem" -out "$scratch/server.csr" >/dev/null 2>&1
cat >"$scratch/server.extensions" <<'EXT'
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:localhost,DNS:directory-fixture,IP:127.0.0.1
EXT
openssl x509 -req -in "$scratch/server.csr" -CA "$scratch/ca.pem" -CAkey "$scratch/ca-key.pem" \
    -CAcreateserial -days 1 -extfile "$scratch/server.extensions" -out "$scratch/server.pem" >/dev/null 2>&1
openssl rand -hex 18 >"$scratch/bind-password"
openssl rand -hex 18 >"$scratch/person-password"
openssl rand -hex 18 >"$scratch/wrong-password"
cat >"$scratch/slapd.conf" <<SLAPD
include /etc/ldap/schema/core.schema
include /etc/ldap/schema/cosine.schema
include /etc/ldap/schema/inetorgperson.schema
pidfile /run/ldap-fixture.pid
argsfile /run/ldap-fixture.args
modulepath /usr/lib/ldap
moduleload back_mdb
TLSCertificateFile /fixture/server.pem
TLSCertificateKeyFile /fixture/server-key.pem
TLSCACertificateFile /fixture/ca.pem
database mdb
maxsize 10485760
suffix "dc=example,dc=test"
rootdn "cn=directory-admin,dc=example,dc=test"
rootpw $(cat "$scratch/bind-password")
directory /fixture/data
access to attrs=userPassword
    by self write
    by anonymous auth
    by * none
access to *
    by users read
    by * none
SLAPD
cat >"$scratch/directory.ldif" <<LDIF
dn: dc=example,dc=test
objectClass: top
objectClass: domain
dc: example

dn: ou=People,dc=example,dc=test
objectClass: top
objectClass: organizationalUnit
ou: People

dn: uid=fixture,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: fixture
cn: LDAP Fixture
givenName: LDAP
sn: Fixture
description: Systems Operations
departmentNumber: FALSE
roomNumber: 512
mail: ldap-fixture@example.test
employeeType: active
employeeNumber: fixture-id
jpegPhoto:: $avatar
userPassword: $(cat "$scratch/person-password")

dn: uid=new-fixture,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: new-fixture
cn: New LDAP Fixture
givenName: New LDAP
departmentNumber: FALSE
roomNumber: 512
sn: Fixture
mail: new-ldap-fixture@example.test
employeeType: active
employeeNumber: new-fixture-id
userPassword: $(cat "$scratch/person-password")

dn: uid=reserved-fixture,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: reserved-fixture
cn: Reserved Address Fixture
sn: Fixture
mail: emailgateway@zulip.com
employeeType: active
employeeNumber: reserved-id
departmentNumber: FALSE
roomNumber: 512
userPassword: $(cat "$scratch/person-password")

dn: uid=disabled,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: disabled
cn: Disabled Fixture
sn: Fixture
mail: disabled@example.test
employeeType: suspended
employeeNumber: suspended-id
userPassword: $(cat "$scratch/person-password")

dn: uid=status-disabled,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: status-disabled
cn: Disabled Status Fixture
sn: Fixture
mail: status-disabled@example.test
employeeType: active
employeeNumber: status-disabled-id
departmentNumber: TRUE
roomNumber: 514
userPassword: $(cat "$scratch/person-password")

dn: uid=duplicate1,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: duplicate1
cn: First Duplicate
sn: Duplicate
mail: duplicate@example.test
employeeType: active
userPassword: $(cat "$scratch/person-password")

dn: uid=duplicate2,ou=People,dc=example,dc=test
objectClass: top
objectClass: inetOrgPerson
uid: duplicate2
cn: Second Duplicate
sn: Duplicate
mail: duplicate@example.test
employeeType: active
userPassword: $(cat "$scratch/person-password")

dn: ou=Groups,dc=example,dc=test
objectClass: top
objectClass: organizationalUnit
ou: Groups

dn: cn=Directory Operations,ou=Groups,dc=example,dc=test
objectClass: groupOfUniqueNames
cn: Directory Operations
uniqueMember: uid=fixture,ou=People,dc=example,dc=test

dn: cn=Directory Rotations,ou=Groups,dc=example,dc=test
objectClass: groupOfUniqueNames
cn: Directory Rotations
uniqueMember: uid=status-disabled,ou=People,dc=example,dc=test

dn: cn=Directory Ignored,ou=Groups,dc=example,dc=test
objectClass: groupOfUniqueNames
cn: Directory Ignored
uniqueMember: uid=fixture,ou=People,dc=example,dc=test
uniqueMember: cn=Directory Nested Test,ou=Groups,dc=example,dc=test

dn: cn=Directory Nested Test,ou=Groups,dc=example,dc=test
objectClass: groupOfUniqueNames
cn: Directory Nested Test
uniqueMember: cn=Directory Ignored,ou=Groups,dc=example,dc=test
LDIF
jq -n --arg url "$url" --rawfile authority "$scratch/ca.pem" --rawfile password "$scratch/bind-password" '{
    url:$url, realm_subdomain:"",
    user_base:"ou=People,dc=example,dc=test",
    user_filter:"(&(objectClass=inetOrgPerson)(employeeType=active))",
    email_attribute:"mail", username_attribute:"uid", identity_attribute:"employeeNumber", full_name_attribute:"cn",
    custom_profile_fields:{ldap_department:"description"},
    groups:{
        base:"ou=Groups,dc=example,dc=test", filter:"(objectClass=groupOfUniqueNames)",
        name_attribute:"cn", member_attribute:"uniqueMember",
        names:["Directory Operations","Directory Rotations","Directory Missing"]
    },
    account_status:{attribute:"departmentNumber",format:"boolean"},
    bind:{dn:"cn=directory-admin,dc=example,dc=test", password:($password | rtrimstr("\n"))},
    certificate_authority_pem:$authority
}' >"$scratch/policy.json"
